//! CPU NO3D SM4/SM5 compute dispatch and indirect dispatch.
//! API contracts follow Wine 12 include/wine/wined3d.h and
//! dlls/wined3d/{cs,device}.c (LGPL-2.1-or-later).
//! Every dispatch validates shader bytecode, view bindings, bounds, and
//! aliasing before execution, runs all threadgroups against private staged
//! UAV storage, and commits outputs only after every thread completes cleanly.
use super::*;
use crate::d3d11::sm5::{
    f16_to_f32, f32_to_f16, Operand, RegIndex, OP_ADD, OP_AND, OP_BFREV, OP_BFI, OP_BREAK,
    OP_BREAKC, OP_BUFINFO, OP_CALL, OP_CALLC, OP_CASE, OP_CONTINUE, OP_CONTINUEC, OP_COUNTBITS,
    OP_CUSTOMDATA, OP_DCL_CONSTANT_BUFFER, OP_DCL_GLOBAL_FLAGS, OP_DCL_INDEXABLE_TEMP,
    OP_DCL_INPUT, OP_DCL_RESOURCE, OP_DCL_RESOURCE_RAW, OP_DCL_RESOURCE_STRUCTURED, OP_DCL_SAMPLER,
    OP_DCL_TEMPS, OP_DCL_TGSM_RAW, OP_DCL_TGSM_STRUCTURED, OP_DCL_THREAD_GROUP, OP_DCL_UAV_RAW,
    OP_DCL_UAV_STRUCTURED, OP_DCL_UAV_TYPED, OP_DEFAULT, OP_DIV, OP_DP2, OP_DP3, OP_DP4, OP_ELSE,
    OP_ENDIF, OP_ENDLOOP, OP_ENDSWITCH, OP_EQ, OP_EXP, OP_F16TOF32, OP_F32TOF16, OP_FIRSTBIT_HI,
    OP_FIRSTBIT_LO, OP_FIRSTBIT_SHI, OP_FRC, OP_FTOI, OP_FTOU, OP_GE, OP_IADD, OP_IBFE, OP_IEQ,
    OP_IF, OP_IGE, OP_ILT, OP_IMAD, OP_IMAX, OP_IMIN, OP_IMUL, OP_INE, OP_INEG, OP_ISHL, OP_ISHR,
    OP_ITOF, OP_LABEL, OP_LD, OP_LD_RAW, OP_LD_STRUCTURED, OP_LOG, OP_LOOP, OP_LT, OP_MAD, OP_MAX,
    OP_MIN, OP_MOV, OP_MOVC, OP_MUL, OP_NE, OP_NOP, OP_NOT, OP_OR, OP_RCP, OP_RESINFO, OP_RET,
    OP_RETC, OP_ROUND_NE, OP_ROUND_NI, OP_ROUND_PI, OP_ROUND_Z, OP_RSQ, OP_SINCOS, OP_SQRT,
    OP_SWAPC, OP_SWITCH, OP_UBFE, OP_UDIV, OP_UGE, OP_ULT, OP_UMAX, OP_UMIN, OP_UMUL, OP_USHR,
    OP_UTOF, OP_XOR, RT_CONSTBUFFER, RT_FUNCTION_BODY, RT_IMMCONST, RT_IMMCONSTBUFFER,
    RT_INDEXABLE_TEMP, RT_NULL, RT_RESOURCE, RT_TEMP,
};
use dxil_metal::dxbc::{Container, FOURCC_SHDR, FOURCC_SHEX};
use std::collections::{BTreeMap, HashMap};

const OP_UMAD: u32 = 0x52;
const OP_LD_UAV_TYPED: u32 = 0xa3;
const OP_STORE_UAV_TYPED: u32 = 0xa4;
const OP_STORE_RAW: u32 = 0xa6;
const OP_STORE_STRUCTURED: u32 = 0xa8;
const OP_ATOMIC_AND: u32 = 0xa9;
const OP_ATOMIC_OR: u32 = 0xaa;
const OP_ATOMIC_XOR: u32 = 0xab;
const OP_ATOMIC_CMP_STORE: u32 = 0xac;
const OP_ATOMIC_IADD: u32 = 0xad;
const OP_ATOMIC_IMAX: u32 = 0xae;
const OP_ATOMIC_IMIN: u32 = 0xaf;
const OP_ATOMIC_UMAX: u32 = 0xb0;
const OP_ATOMIC_UMIN: u32 = 0xb1;
const OP_SYNC: u32 = 0xbe;

const RT_UAV: u32 = 30;
const RT_TGSM: u32 = 31;
const RT_THREAD_ID: u32 = 32;
const RT_THREAD_GROUP_ID: u32 = 33;
const RT_THREAD_ID_IN_GROUP: u32 = 34;
const RT_THREAD_ID_IN_GROUP_FLATTENED: u32 = 36;

const SATURATE_BIT: u32 = 1 << 13;
const COND_NZ_BIT: u32 = 1 << 18;
const WINED3D_BIND_INDIRECT_BUFFER: u32 = 0x100;
const MAX_GROUPS_PER_DIM: u32 = 65535;
const MAX_INVOCATIONS: u64 = 1_048_576;
const MAX_STEPS_PER_THREAD: usize = 1_000_000;
const MAX_CONTROL_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScalarKind {
    Float,
    Uint,
    Sint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewKind {
    Raw,
    Structured(u32),
    TypedBuffer(ScalarKind),
    Texture2D(ScalarKind),
    Texture2DArray(ScalarKind),
}

#[derive(Clone, Copy, Debug)]
struct TgsmDecl {
    stride: Option<u32>,
    bytes: usize,
}

#[derive(Clone)]
struct Insn {
    op: u32,
    token: u32,
    tex_offset: [i32; 3],
    operands: Vec<Operand>,
}

struct Program {
    group: [u32; 3],
    temps: usize,
    x_temps: HashMap<u32, usize>,
    icb: Vec<[u32; 4]>,
    cbs: BTreeMap<u32, u32>,
    srvs: BTreeMap<u32, ViewKind>,
    uavs: BTreeMap<u32, ViewKind>,
    tgsm: BTreeMap<u32, TgsmDecl>,
    insns: Vec<Insn>,
    has_barrier: bool,
    labels: HashMap<u32, usize>,
    if_jumps: HashMap<usize, (usize, usize)>,
    else_jumps: HashMap<usize, usize>,
    loop_end: HashMap<usize, usize>,
    end_to_loop: HashMap<usize, usize>,
    switch_map: HashMap<usize, (Vec<(u32, usize)>, Option<usize>, usize)>,
}

fn scalar_from_return(word: u32) -> Result<ScalarKind, i32> {
    match word {
        0x1111 | 0x2222 | 0x5555 => Ok(ScalarKind::Float),
        0x3333 => Ok(ScalarKind::Sint),
        0x4444 => Ok(ScalarKind::Uint),
        _ => Err(NOT_AVAILABLE),
    }
}

fn typed_view_kind(dim: u32, ret_word: u32) -> Result<ViewKind, i32> {
    let scalar = scalar_from_return(ret_word)?;
    match dim {
        1 => Ok(ViewKind::TypedBuffer(scalar)),
        3 => Ok(ViewKind::Texture2D(scalar)),
        8 => Ok(ViewKind::Texture2DArray(scalar)),
        _ => Err(NOT_AVAILABLE),
    }
}

fn imm_slot(opnd: &Operand) -> Result<u32, i32> {
    match opnd.indices.first() {
        Some(RegIndex::Imm(v)) => Ok(*v),
        Some(RegIndex::Rel { .. }) => Err(NOT_AVAILABLE),
        None => Err(INVALID),
    }
}

fn check_operand_reg(opnd: &Operand, nested: bool) -> Result<(), i32> {
    match opnd.reg_type {
        RT_TEMP | RT_INDEXABLE_TEMP | RT_IMMCONST | RT_CONSTBUFFER | RT_IMMCONSTBUFFER
        | RT_NULL | RT_RESOURCE | RT_UAV | RT_TGSM | RT_THREAD_ID | RT_THREAD_GROUP_ID
        | RT_THREAD_ID_IN_GROUP | RT_THREAD_ID_IN_GROUP_FLATTENED | RT_FUNCTION_BODY => {}
        _ => return Err(NOT_AVAILABLE),
    }
    for (dim, idx) in opnd.indices.iter().enumerate() {
        if let RegIndex::Rel { addr, .. } = idx {
            if nested {
                return Err(NOT_AVAILABLE);
            }
            if !matches!(
                (opnd.reg_type, dim),
                (RT_CONSTBUFFER, 1) | (RT_IMMCONSTBUFFER, 0) | (RT_INDEXABLE_TEMP, 1)
            ) {
                return Err(NOT_AVAILABLE);
            }
            check_operand_reg(addr, true)?;
        }
    }
    Ok(())
}

fn expected_operands(op: u32) -> Option<usize> {
    Some(match op {
        OP_NOP | OP_ELSE | OP_ENDIF | OP_LOOP | OP_ENDLOOP | OP_BREAK | OP_CONTINUE
        | OP_DEFAULT | OP_ENDSWITCH | OP_RET | OP_SYNC => 0,
        OP_IF | OP_BREAKC | OP_CONTINUEC | OP_SWITCH | OP_CASE | OP_RETC | OP_LABEL | OP_CALL => 1,
        OP_CALLC | OP_MOV | OP_FRC | OP_SQRT | OP_RSQ | OP_RCP | OP_EXP | OP_LOG | OP_ROUND_NE
        | OP_ROUND_NI | OP_ROUND_PI | OP_ROUND_Z | OP_FTOI | OP_FTOU | OP_ITOF | OP_UTOF
        | OP_F32TOF16 | OP_F16TOF32 | OP_INEG | OP_NOT | OP_COUNTBITS | OP_FIRSTBIT_HI
        | OP_FIRSTBIT_LO | OP_FIRSTBIT_SHI | OP_BFREV | OP_BUFINFO => 2,
        OP_ADD | OP_MUL | OP_DIV | OP_DP2 | OP_DP3 | OP_DP4 | OP_MIN | OP_MAX | OP_EQ | OP_NE
        | OP_LT | OP_GE | OP_IADD | OP_IMAX | OP_IMIN | OP_IEQ | OP_INE | OP_IGE | OP_ILT
        | OP_ISHL | OP_ISHR | OP_UMAX | OP_UMIN | OP_UGE | OP_ULT | OP_USHR | OP_AND | OP_OR
        | OP_XOR | OP_SINCOS | OP_LD | OP_LD_UAV_TYPED | OP_STORE_UAV_TYPED | OP_LD_RAW
        | OP_STORE_RAW | OP_RESINFO | OP_ATOMIC_AND | OP_ATOMIC_OR | OP_ATOMIC_XOR
        | OP_ATOMIC_IADD | OP_ATOMIC_IMAX | OP_ATOMIC_IMIN | OP_ATOMIC_UMAX | OP_ATOMIC_UMIN => 3,
        OP_MAD | OP_MOVC | OP_IMAD | OP_UMAD | OP_IMUL | OP_UMUL | OP_UDIV | OP_UBFE | OP_IBFE
        | OP_LD_STRUCTURED | OP_STORE_STRUCTURED | OP_ATOMIC_CMP_STORE => 4,
        OP_SWAPC | OP_BFI => 5,
        _ => return None,
    })
}

impl Program {
    fn parse(dxbc: &[u8]) -> Result<Self, i32> {
        let container = Container::parse(dxbc).map_err(|_| INVALID)?;
        let chunk = container
            .part(FOURCC_SHEX)
            .or_else(|| container.part(FOURCC_SHDR))
            .ok_or(INVALID)?;
        if chunk.len() < 8 || chunk.len() % 4 != 0 {
            return Err(INVALID);
        }
        let words: Vec<u32> = chunk
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        if words[1] as usize != words.len() {
            return Err(INVALID);
        }
        let stage = words[0] >> 16;
        if stage != 5 {
            return Err(INVALID);
        }
        match words[0] & 0xffff {
            0x40 | 0x41 | 0x50 => {}
            0x51 => return Err(NOT_AVAILABLE),
            _ => return Err(INVALID),
        }

        let mut group: Option<[u32; 3]> = None;
        let mut temps = 0usize;
        let mut x_temps = HashMap::new();
        let mut icb = Vec::new();
        let mut cbs = BTreeMap::new();
        let mut srvs = BTreeMap::new();
        let mut uavs = BTreeMap::new();
        let mut tgsm = BTreeMap::new();
        let mut tgsm_total = 0usize;
        let mut insns = Vec::new();
        let mut has_barrier = false;

        let mut pos = 2usize;
        while pos < words.len() {
            let token = words[pos];
            let op = token & 0x7ff;
            let len = if op == OP_CUSTOMDATA {
                words.get(pos + 1).copied().unwrap_or(0) as usize
            } else {
                ((token >> 24) & 0x7f) as usize
            };
            let min_len = if op == OP_CUSTOMDATA { 2 } else { 1 };
            if len < min_len || pos + len > words.len() {
                return Err(INVALID);
            }
            let end = pos + len;
            let slice = &words[pos..end];
            pos = end;

            if op == OP_CUSTOMDATA {
                match token >> 11 {
                    0 | 1 => continue,
                    3 => {
                        let data = &slice[2..];
                        if data.is_empty() || data.len() % 4 != 0 || data.len() > 4096 * 4 {
                            return Err(INVALID);
                        }
                        if !icb.is_empty() {
                            return Err(INVALID);
                        }
                        for c in data.chunks_exact(4) {
                            icb.push([c[0], c[1], c[2], c[3]]);
                        }
                        continue;
                    }
                    _ => return Err(NOT_AVAILABLE),
                }
            }

            match op {
                OP_DCL_GLOBAL_FLAGS => continue,
                OP_DCL_TEMPS => {
                    if slice.len() != 2 || slice[1] > 4096 {
                        return Err(INVALID);
                    }
                    temps = temps.max(slice[1] as usize);
                    continue;
                }
                OP_DCL_INDEXABLE_TEMP => {
                    if slice.len() < 3 || slice[2] > 65536 {
                        return Err(INVALID);
                    }
                    x_temps.insert(slice[1], slice[2] as usize);
                    continue;
                }
                OP_DCL_THREAD_GROUP => {
                    if slice.len() != 4 || group.is_some() {
                        return Err(INVALID);
                    }
                    let [x, y, z] = [slice[1], slice[2], slice[3]];
                    if x == 0
                        || y == 0
                        || z == 0
                        || x > 1024
                        || y > 1024
                        || z > 64
                        || x.saturating_mul(y).saturating_mul(z) > 1024
                    {
                        return Err(INVALID);
                    }
                    group = Some([x, y, z]);
                    continue;
                }
                OP_DCL_INPUT => {
                    let mut p = 1;
                    let opnd = Operand::decode(slice, &mut p).map_err(|_| INVALID)?;
                    if p != slice.len() {
                        return Err(INVALID);
                    }
                    if !matches!(
                        opnd.reg_type,
                        RT_THREAD_ID
                            | RT_THREAD_GROUP_ID
                            | RT_THREAD_ID_IN_GROUP
                            | RT_THREAD_ID_IN_GROUP_FLATTENED
                    ) {
                        return Err(INVALID);
                    }
                    continue;
                }
                OP_DCL_CONSTANT_BUFFER => {
                    let mut p = 1;
                    let opnd = Operand::decode(slice, &mut p).map_err(|_| INVALID)?;
                    if p != slice.len() || opnd.reg_type != RT_CONSTBUFFER || opnd.indices.len() != 2
                    {
                        return Err(INVALID);
                    }
                    let slot = match opnd.indices[0] {
                        RegIndex::Imm(s) if s < 15 => s,
                        _ => return Err(INVALID),
                    };
                    let vectors = match opnd.indices[1] {
                        RegIndex::Imm(v) if (1..=4096).contains(&v) => v,
                        RegIndex::Imm(0) => return Err(NOT_AVAILABLE),
                        _ => return Err(INVALID),
                    };
                    if cbs.insert(slot, vectors).is_some() {
                        return Err(INVALID);
                    }
                    continue;
                }
                OP_DCL_SAMPLER => {
                    let mut p = 1;
                    let _ = Operand::decode(slice, &mut p).map_err(|_| INVALID)?;
                    if p != slice.len() {
                        return Err(INVALID);
                    }
                    continue;
                }
                OP_DCL_RESOURCE | OP_DCL_UAV_TYPED => {
                    let mut p = 1;
                    let opnd = Operand::decode(slice, &mut p).map_err(|_| INVALID)?;
                    if p + 1 != slice.len() {
                        return Err(INVALID);
                    }
                    let dim = (token >> 11) & 31;
                    let kind = typed_view_kind(dim, slice[p])?;
                    let slot = imm_slot(&opnd)?;
                    if op == OP_DCL_RESOURCE {
                        if opnd.reg_type != RT_RESOURCE
                            || slot >= 128
                            || srvs.insert(slot, kind).is_some()
                        {
                            return Err(INVALID);
                        }
                    } else if opnd.reg_type != RT_UAV
                        || slot >= 8
                        || uavs.insert(slot, kind).is_some()
                    {
                        return Err(INVALID);
                    }
                    continue;
                }
                OP_DCL_RESOURCE_RAW | OP_DCL_UAV_RAW => {
                    let mut p = 1;
                    let opnd = Operand::decode(slice, &mut p).map_err(|_| INVALID)?;
                    if p != slice.len() {
                        return Err(INVALID);
                    }
                    let slot = imm_slot(&opnd)?;
                    if op == OP_DCL_RESOURCE_RAW {
                        if opnd.reg_type != RT_RESOURCE
                            || slot >= 128
                            || srvs.insert(slot, ViewKind::Raw).is_some()
                        {
                            return Err(INVALID);
                        }
                    } else if opnd.reg_type != RT_UAV
                        || slot >= 8
                        || uavs.insert(slot, ViewKind::Raw).is_some()
                    {
                        return Err(INVALID);
                    }
                    continue;
                }
                OP_DCL_RESOURCE_STRUCTURED | OP_DCL_UAV_STRUCTURED => {
                    let mut p = 1;
                    let opnd = Operand::decode(slice, &mut p).map_err(|_| INVALID)?;
                    if p + 1 != slice.len() {
                        return Err(INVALID);
                    }
                    let stride = slice[p];
                    if stride == 0 || stride % 4 != 0 || stride > 2048 {
                        return Err(INVALID);
                    }
                    let slot = imm_slot(&opnd)?;
                    if op == OP_DCL_RESOURCE_STRUCTURED {
                        if opnd.reg_type != RT_RESOURCE
                            || slot >= 128
                            || srvs.insert(slot, ViewKind::Structured(stride)).is_some()
                        {
                            return Err(INVALID);
                        }
                    } else if opnd.reg_type != RT_UAV
                        || slot >= 8
                        || uavs.insert(slot, ViewKind::Structured(stride)).is_some()
                    {
                        return Err(INVALID);
                    }
                    continue;
                }
                OP_DCL_TGSM_RAW => {
                    let mut p = 1;
                    let opnd = Operand::decode(slice, &mut p).map_err(|_| INVALID)?;
                    if p + 1 != slice.len() || opnd.reg_type != RT_TGSM {
                        return Err(INVALID);
                    }
                    let id = imm_slot(&opnd)?;
                    let bytes = slice[p] as usize;
                    if bytes == 0 || bytes % 4 != 0 || bytes > 32768usize.saturating_sub(tgsm_total)
                    {
                        return Err(INVALID);
                    }
                    tgsm_total += bytes;
                    if tgsm
                        .insert(id, TgsmDecl { stride: None, bytes })
                        .is_some()
                    {
                        return Err(INVALID);
                    }
                    continue;
                }
                OP_DCL_TGSM_STRUCTURED => {
                    let mut p = 1;
                    let opnd = Operand::decode(slice, &mut p).map_err(|_| INVALID)?;
                    if p + 2 != slice.len() || opnd.reg_type != RT_TGSM {
                        return Err(INVALID);
                    }
                    let id = imm_slot(&opnd)?;
                    let stride = slice[p];
                    let count = slice[p + 1];
                    if stride == 0 || stride % 4 != 0 || stride > 2048 {
                        return Err(INVALID);
                    }
                    let bytes = (stride as usize).checked_mul(count as usize).ok_or(INVALID)?;
                    if bytes == 0 || bytes > 32768usize.saturating_sub(tgsm_total) {
                        return Err(INVALID);
                    }
                    tgsm_total += bytes;
                    if tgsm
                        .insert(
                            id,
                            TgsmDecl {
                                stride: Some(stride),
                                bytes,
                            },
                        )
                        .is_some()
                    {
                        return Err(INVALID);
                    }
                    continue;
                }
                _ => {}
            }

            let Some(want_ops) = expected_operands(op) else {
                return Err(NOT_AVAILABLE);
            };
            if op == OP_SYNC {
                let flags = token & 0xfff800;
                match flags {
                    0x1000 => {}
                    0x0800 | 0x1800 => has_barrier = true,
                    _ => return Err(NOT_AVAILABLE),
                }
            }

            let mut p = 1usize;
            let mut ext_tok = token;
            let mut tex_offset = [0i32; 3];
            while ext_tok >> 31 != 0 {
                if p >= slice.len() {
                    return Err(INVALID);
                }
                ext_tok = slice[p];
                p += 1;
                let v = ext_tok & 0x7fff_ffff;
                match v & 63 {
                    1 => {
                        tex_offset = std::array::from_fn(|i| {
                            let n = ((v >> (9 + 4 * i)) & 15) as i32;
                            (n ^ 8) - 8
                        });
                    }
                    2 | 3 => {}
                    _ => return Err(NOT_AVAILABLE),
                }
            }

            let mut operands = Vec::with_capacity(want_ops);
            while p < slice.len() {
                let opnd = Operand::decode(slice, &mut p).map_err(|_| INVALID)?;
                check_operand_reg(&opnd, false)?;
                operands.push(opnd);
            }
            if operands.len() != want_ops {
                return Err(INVALID);
            }

            validate_mem_op(op, &operands, &srvs, &uavs, &tgsm)?;
            insns.push(Insn {
                op,
                token,
                tex_offset,
                operands,
            });
        }

        let group = group.ok_or(INVALID)?;
        if insns.last().map(|i| i.op) != Some(OP_RET) {
            return Err(INVALID);
        }

        let mut labels = HashMap::new();
        let mut if_jumps = HashMap::new();
        let mut else_jumps = HashMap::new();
        let mut loop_end = HashMap::new();
        let mut end_to_loop = HashMap::new();
        let mut switch_map = HashMap::new();
        let mut if_stack: Vec<(usize, Option<usize>)> = Vec::new();
        let mut loop_stack: Vec<usize> = Vec::new();
        let mut switch_stack: Vec<(usize, Vec<(u32, usize)>, Option<usize>)> = Vec::new();

        for (i, ins) in insns.iter().enumerate() {
            let depth = if_stack.len() + loop_stack.len() + switch_stack.len();
            if depth > MAX_CONTROL_DEPTH {
                return Err(INVALID);
            }
            match ins.op {
                OP_LABEL => {
                    let id = imm_slot(&ins.operands[0])?;
                    labels.insert(id, i);
                }
                OP_IF => if_stack.push((i, None)),
                OP_ELSE => {
                    let top = if_stack.last_mut().ok_or(INVALID)?;
                    if top.1.is_some() {
                        return Err(INVALID);
                    }
                    top.1 = Some(i);
                }
                OP_ENDIF => {
                    let (if_idx, else_idx) = if_stack.pop().ok_or(INVALID)?;
                    let false_target = else_idx.map_or(i, |e| e + 1);
                    if_jumps.insert(if_idx, (false_target, i));
                    if let Some(e) = else_idx {
                        else_jumps.insert(e, i);
                    }
                }
                OP_LOOP => loop_stack.push(i),
                OP_ENDLOOP => {
                    let start = loop_stack.pop().ok_or(INVALID)?;
                    loop_end.insert(start, i);
                    end_to_loop.insert(i, start);
                }
                OP_SWITCH => switch_stack.push((i, Vec::new(), None)),
                OP_CASE => {
                    let top = switch_stack.last_mut().ok_or(INVALID)?;
                    let val = ins.operands[0].imm_u32.first().copied().ok_or(INVALID)?;
                    top.1.push((val, i + 1));
                }
                OP_DEFAULT => {
                    let top = switch_stack.last_mut().ok_or(INVALID)?;
                    if top.2.is_some() {
                        return Err(INVALID);
                    }
                    top.2 = Some(i + 1);
                }
                OP_ENDSWITCH => {
                    let (sw_idx, cases, def) = switch_stack.pop().ok_or(INVALID)?;
                    switch_map.insert(sw_idx, (cases, def, i));
                }
                _ => {}
            }
        }
        if !if_stack.is_empty() || !loop_stack.is_empty() || !switch_stack.is_empty() {
            return Err(INVALID);
        }

        Ok(Self {
            group,
            temps,
            x_temps,
            icb,
            cbs,
            srvs,
            uavs,
            tgsm,
            insns,
            has_barrier,
            labels,
            if_jumps,
            else_jumps,
            loop_end,
            end_to_loop,
            switch_map,
        })
    }
}

fn validate_mem_op(
    op: u32,
    operands: &[Operand],
    srvs: &BTreeMap<u32, ViewKind>,
    uavs: &BTreeMap<u32, ViewKind>,
    tgsm: &BTreeMap<u32, TgsmDecl>,
) -> Result<(), i32> {
    let lookup_view = |opnd: &Operand| -> Result<ViewKind, i32> {
        let slot = imm_slot(opnd)?;
        match opnd.reg_type {
            RT_RESOURCE => srvs.get(&slot).copied().ok_or(INVALID),
            RT_UAV => uavs.get(&slot).copied().ok_or(INVALID),
            RT_TGSM => {
                let g = tgsm.get(&slot).ok_or(INVALID)?;
                Ok(g.stride.map_or(ViewKind::Raw, ViewKind::Structured))
            }
            _ => Err(INVALID),
        }
    };
    match op {
        OP_LD => {
            if operands[2].reg_type != RT_RESOURCE {
                return Err(INVALID);
            }
            let kind = lookup_view(&operands[2])?;
            if !matches!(
                kind,
                ViewKind::TypedBuffer(_) | ViewKind::Texture2D(_) | ViewKind::Texture2DArray(_)
            ) {
                return Err(INVALID);
            }
        }
        OP_LD_UAV_TYPED => {
            if operands[2].reg_type != RT_UAV {
                return Err(INVALID);
            }
            let kind = lookup_view(&operands[2])?;
            if !matches!(
                kind,
                ViewKind::TypedBuffer(_) | ViewKind::Texture2D(_) | ViewKind::Texture2DArray(_)
            ) {
                return Err(INVALID);
            }
        }
        OP_STORE_UAV_TYPED => {
            if operands[0].reg_type != RT_UAV || operands[0].write_mask() != 15 {
                return Err(INVALID);
            }
            let kind = lookup_view(&operands[0])?;
            if !matches!(
                kind,
                ViewKind::TypedBuffer(_) | ViewKind::Texture2D(_) | ViewKind::Texture2DArray(_)
            ) {
                return Err(INVALID);
            }
        }
        OP_LD_RAW => {
            if lookup_view(&operands[2])? != ViewKind::Raw {
                return Err(INVALID);
            }
        }
        OP_STORE_RAW => {
            if !matches!(operands[0].reg_type, RT_UAV | RT_TGSM)
                || !matches!(operands[0].write_mask(), 1 | 3 | 7 | 15)
                || lookup_view(&operands[0])? != ViewKind::Raw
            {
                return Err(INVALID);
            }
        }
        OP_LD_STRUCTURED => {
            if !matches!(lookup_view(&operands[3])?, ViewKind::Structured(_)) {
                return Err(INVALID);
            }
        }
        OP_STORE_STRUCTURED => {
            if !matches!(operands[0].reg_type, RT_UAV | RT_TGSM)
                || !matches!(operands[0].write_mask(), 1 | 3 | 7 | 15)
                || !matches!(lookup_view(&operands[0])?, ViewKind::Structured(_))
            {
                return Err(INVALID);
            }
        }
        OP_BUFINFO => {
            if !matches!(operands[1].reg_type, RT_RESOURCE | RT_UAV) {
                return Err(INVALID);
            }
            let kind = lookup_view(&operands[1])?;
            if !matches!(
                kind,
                ViewKind::Raw | ViewKind::Structured(_) | ViewKind::TypedBuffer(_)
            ) {
                return Err(INVALID);
            }
        }
        OP_RESINFO => {
            if !matches!(operands[2].reg_type, RT_RESOURCE | RT_UAV) {
                return Err(INVALID);
            }
            let kind = lookup_view(&operands[2])?;
            if !matches!(kind, ViewKind::Texture2D(_) | ViewKind::Texture2DArray(_)) {
                return Err(INVALID);
            }
        }
        OP_ATOMIC_AND
        | OP_ATOMIC_OR
        | OP_ATOMIC_XOR
        | OP_ATOMIC_CMP_STORE
        | OP_ATOMIC_IADD
        | OP_ATOMIC_IMAX
        | OP_ATOMIC_IMIN
        | OP_ATOMIC_UMAX
        | OP_ATOMIC_UMIN => {
            if !matches!(operands[0].reg_type, RT_UAV | RT_TGSM) {
                return Err(INVALID);
            }
            let kind = lookup_view(&operands[0])?;
            if matches!(
                kind,
                ViewKind::TypedBuffer(ScalarKind::Float)
                    | ViewKind::Texture2D(ScalarKind::Float)
                    | ViewKind::Texture2DArray(ScalarKind::Float)
            ) {
                return Err(INVALID);
            }
        }
        _ => {}
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Staged CPU Resource Snapshots (Zero Partial Writes on Any Failure)
// ---------------------------------------------------------------------------

struct TexMip {
    sub_idx: u32,
    width: u32,
    height: u32,
    bytes: Vec<u8>,
}

enum StagedView {
    Raw {
        resource: usize,
        byte_offset: usize,
        bytes: Vec<u8>,
    },
    Structured {
        resource: usize,
        byte_offset: usize,
        stride: usize,
        count: u32,
        bytes: Vec<u8>,
    },
    TypedBuffer {
        resource: usize,
        byte_offset: usize,
        codec: Codec,
        scalar: ScalarKind,
        count: u32,
        bytes: Vec<u8>,
    },
    Texture2D {
        resource: usize,
        codec: Codec,
        scalar: ScalarKind,
        mip_count: u32,
        layer_count: u32,
        is_array: bool,
        mips: Vec<TexMip>, // indexed as layer * mip_count + mip
    },
}

#[derive(Clone, Copy)]
struct Claim {
    resource: usize,
    sub: u32,
    start: usize,
    end: usize,
}

impl Claim {
    fn overlaps(self, other: Self) -> bool {
        self.resource == other.resource
            && self.sub == other.sub
            && self.start < other.end
            && other.start < self.end
    }
}

fn codec_matches_scalar(codec: Codec, format: u32, scalar: ScalarKind) -> bool {
    match scalar {
        ScalarKind::Float => codec.normalized(),
        ScalarKind::Uint => !codec.normalized() && !Codec::signed_int(format),
        ScalarKind::Sint => !codec.normalized() && Codec::signed_int(format),
    }
}

fn stage_view(
    device: usize,
    info: ViewInfo,
    expected: ViewKind,
    writable: bool,
    claims: &mut Vec<Claim>,
) -> Result<StagedView, i32> {
    if info.device != device {
        return Err(INVALID);
    }
    access::<Resource, _>(info.resource, |r| {
        if r.device != device {
            return Err(INVALID);
        }
        let required_bind = if writable { 0x80 } else { 8 };
        if r.desc.bind & required_bind != required_bind {
            return Err(INVALID);
        }
        match expected {
            ViewKind::Raw => {
                if r.texture() || info.desc[1] & 1 == 0 || r.stride != 0 {
                    return Err(INVALID);
                }
                let s = &r.subs[0];
                if s.busy() || !s.available(writable) {
                    return Err(INVALID);
                }
                let byte_offset = (info.desc[2] as usize).checked_mul(4).ok_or(INVALID)?;
                let byte_len = (info.desc[3] as usize).checked_mul(4).ok_or(INVALID)?;
                let end = byte_offset.checked_add(byte_len).ok_or(INVALID)?;
                if end > s.size as usize {
                    return Err(INVALID);
                }
                let mut bytes = vec![0u8; byte_len];
                if byte_len != 0 {
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            (s.addr() + byte_offset) as *const u8,
                            bytes.as_mut_ptr(),
                            byte_len,
                        );
                    }
                }
                claims.push(Claim {
                    resource: info.resource,
                    sub: 0,
                    start: byte_offset,
                    end,
                });
                Ok(StagedView::Raw {
                    resource: info.resource,
                    byte_offset,
                    bytes,
                })
            }
            ViewKind::Structured(stride) => {
                if r.texture() || info.desc[1] & 1 != 0 || r.stride != stride || stride == 0 {
                    return Err(INVALID);
                }
                let s = &r.subs[0];
                if s.busy() || !s.available(writable) {
                    return Err(INVALID);
                }
                let stride_usize = stride as usize;
                let byte_offset = (info.desc[2] as usize)
                    .checked_mul(stride_usize)
                    .ok_or(INVALID)?;
                let byte_len = (info.desc[3] as usize)
                    .checked_mul(stride_usize)
                    .ok_or(INVALID)?;
                let end = byte_offset.checked_add(byte_len).ok_or(INVALID)?;
                if end > s.size as usize {
                    return Err(INVALID);
                }
                let mut bytes = vec![0u8; byte_len];
                if byte_len != 0 {
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            (s.addr() + byte_offset) as *const u8,
                            bytes.as_mut_ptr(),
                            byte_len,
                        );
                    }
                }
                claims.push(Claim {
                    resource: info.resource,
                    sub: 0,
                    start: byte_offset,
                    end,
                });
                Ok(StagedView::Structured {
                    resource: info.resource,
                    byte_offset,
                    stride: stride_usize,
                    count: info.desc[3],
                    bytes,
                })
            }
            ViewKind::TypedBuffer(scalar) => {
                if r.texture() || info.desc[1] & 1 != 0 || r.stride != 0 {
                    return Err(INVALID);
                }
                let codec = Codec::new(info.format).ok_or(NOT_AVAILABLE)?;
                if !codec_matches_scalar(codec, info.format, scalar) {
                    return Err(INVALID);
                }
                let s = &r.subs[0];
                if s.busy() || !s.available(writable) {
                    return Err(INVALID);
                }
                let byte_offset = (info.desc[2] as usize)
                    .checked_mul(codec.size)
                    .ok_or(INVALID)?;
                let byte_len = (info.desc[3] as usize)
                    .checked_mul(codec.size)
                    .ok_or(INVALID)?;
                let end = byte_offset.checked_add(byte_len).ok_or(INVALID)?;
                if end > s.size as usize {
                    return Err(INVALID);
                }
                let mut bytes = vec![0u8; byte_len];
                if byte_len != 0 {
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            (s.addr() + byte_offset) as *const u8,
                            bytes.as_mut_ptr(),
                            byte_len,
                        );
                    }
                }
                claims.push(Claim {
                    resource: info.resource,
                    sub: 0,
                    start: byte_offset,
                    end,
                });
                Ok(StagedView::TypedBuffer {
                    resource: info.resource,
                    byte_offset,
                    codec,
                    scalar,
                    count: info.desc[3],
                    bytes,
                })
            }
            ViewKind::Texture2D(scalar) | ViewKind::Texture2DArray(scalar) => {
                if !r.texture()
                    || r.desc.kind != 3
                    || r.layout.planar
                    || r.layout.bw != 1
                    || r.layout.bh != 1
                {
                    return Err(INVALID);
                }
                let codec = Codec::new(info.format).ok_or(NOT_AVAILABLE)?;
                if !codec_matches_scalar(codec, info.format, scalar)
                    || codec.size != r.layout.bytes as usize
                {
                    return Err(INVALID);
                }
                let [_, _, first_mip, mip_count, first_layer, layer_count] = info.desc;
                let is_array = matches!(expected, ViewKind::Texture2DArray(_));
                if mip_count == 0 || layer_count == 0 || (writable && mip_count != 1) {
                    return Err(INVALID);
                }
                if !is_array && layer_count != 1 {
                    return Err(INVALID);
                }
                let total_subs = (layer_count as usize)
                    .checked_mul(mip_count as usize)
                    .ok_or(E_OUTOFMEMORY)?;
                let mut mips = Vec::with_capacity(total_subs);
                for layer in 0..layer_count {
                    for mip in 0..mip_count {
                        let sub_idx = (first_layer + layer) * r.levels + (first_mip + mip);
                        let s = r.subs.get(sub_idx as usize).ok_or(INVALID)?;
                        if s.busy() || !s.available(writable) {
                            return Err(INVALID);
                        }
                        let [w, h, _] = s.dims;
                        let row_bytes = (w as usize).checked_mul(codec.size).ok_or(E_OUTOFMEMORY)?;
                        let total = row_bytes.checked_mul(h as usize).ok_or(E_OUTOFMEMORY)?;
                        let mut bytes = vec![0u8; total];
                        for y in 0..h as usize {
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    (s.addr() + y * s.row as usize) as *const u8,
                                    bytes.as_mut_ptr().add(y * row_bytes),
                                    row_bytes,
                                );
                            }
                        }
                        claims.push(Claim {
                            resource: info.resource,
                            sub: sub_idx,
                            start: 0,
                            end: s.size as usize,
                        });
                        mips.push(TexMip {
                            sub_idx,
                            width: w,
                            height: h,
                            bytes,
                        });
                    }
                }
                Ok(StagedView::Texture2D {
                    resource: info.resource,
                    codec,
                    scalar,
                    mip_count,
                    layer_count,
                    is_array,
                    mips,
                })
            }
        }
    })
    .ok_or(INVALID)?
}

impl StagedView {
    fn read_raw(&self, byte_off: usize) -> [u32; 4] {
        let Self::Raw { bytes, .. } = self else {
            return [0; 4];
        };
        read_raw_words(bytes, byte_off)
    }

    fn write_raw(&mut self, byte_off: usize, mask: u8, val: [u32; 4]) {
        if let Self::Raw { bytes, .. } = self {
            write_raw_words(bytes, byte_off, mask, val);
        }
    }

    fn read_structured(&self, elem: usize, member: usize) -> [u32; 4] {
        let Self::Structured { stride, bytes, .. } = self else {
            return [0; 4];
        };
        read_structured_words(bytes, *stride, elem, member)
    }

    fn write_structured(&mut self, elem: usize, member: usize, mask: u8, val: [u32; 4]) {
        if let Self::Structured { stride, bytes, .. } = self {
            write_structured_words(bytes, *stride, elem, member, mask, val);
        }
    }

    fn read_typed(&self, coord: [u32; 4], tex_offset: [i32; 3], has_mip: bool) -> [u32; 4] {
        match self {
            Self::TypedBuffer {
                codec,
                scalar,
                count,
                bytes,
                ..
            } => {
                let idx = coord[0];
                if idx >= *count {
                    return [0; 4];
                }
                let off = idx as usize * codec.size;
                decode_typed_element(&bytes[off..off + codec.size], *codec, *scalar)
            }
            Self::Texture2D {
                codec,
                scalar,
                mip_count,
                layer_count,
                is_array,
                mips,
                ..
            } => {
                let mip = if has_mip { coord[3] } else { 0 };
                let layer = if *is_array { coord[2] } else { 0 };
                if mip >= *mip_count || layer >= *layer_count {
                    return [0; 4];
                }
                let m = &mips[(layer * *mip_count + mip) as usize];
                let x = (coord[0] as i32).wrapping_add(tex_offset[0]);
                let y = (coord[1] as i32).wrapping_add(tex_offset[1]);
                if x < 0 || y < 0 || x as u32 >= m.width || y as u32 >= m.height {
                    return [0; 4];
                }
                let off = (y as usize * m.width as usize + x as usize) * codec.size;
                decode_typed_element(&m.bytes[off..off + codec.size], *codec, *scalar)
            }
            _ => [0; 4],
        }
    }

    fn write_typed(&mut self, coord: [u32; 4], val: [u32; 4]) {
        match self {
            Self::TypedBuffer {
                codec,
                scalar,
                count,
                bytes,
                ..
            } => {
                let idx = coord[0];
                if idx >= *count {
                    return;
                }
                let off = idx as usize * codec.size;
                encode_typed_element(&mut bytes[off..off + codec.size], *codec, *scalar, val);
            }
            Self::Texture2D {
                codec,
                scalar,
                mip_count,
                layer_count,
                is_array,
                mips,
                ..
            } => {
                let layer = if *is_array { coord[2] } else { 0 };
                if layer >= *layer_count {
                    return;
                }
                let m = &mut mips[(layer * *mip_count) as usize];
                let (x, y) = (coord[0], coord[1]);
                if x >= m.width || y >= m.height {
                    return;
                }
                let off = (y as usize * m.width as usize + x as usize) * codec.size;
                encode_typed_element(&mut m.bytes[off..off + codec.size], *codec, *scalar, val);
            }
            _ => {}
        }
    }

    fn atomic_op(&mut self, op: u32, addr: [u32; 4], cmp: u32, val: u32) {
        match self {
            Self::Raw { bytes, .. } => {
                apply_atomic_raw(bytes, addr[0] as usize, op, cmp, val);
            }
            Self::Structured { stride, bytes, .. } => {
                apply_atomic_structured(bytes, *stride, addr[0] as usize, addr[1] as usize, op, cmp, val);
            }
            Self::TypedBuffer {
                codec,
                scalar,
                count,
                bytes,
                ..
            } => {
                if codec.size == 4 && *scalar != ScalarKind::Float && addr[0] < *count {
                    apply_atomic_raw(bytes, addr[0] as usize * 4, op, cmp, val);
                }
            }
            Self::Texture2D {
                codec,
                scalar,
                mip_count,
                layer_count,
                is_array,
                mips,
                ..
            } => {
                if codec.size == 4 && *scalar != ScalarKind::Float {
                    let layer = if *is_array { addr[2] } else { 0 };
                    if layer < *layer_count {
                        let m = &mut mips[(layer * *mip_count) as usize];
                        if addr[0] < m.width && addr[1] < m.height {
                            let off = (addr[1] as usize * m.width as usize + addr[0] as usize) * 4;
                            apply_atomic_raw(&mut m.bytes, off, op, cmp, val);
                        }
                    }
                }
            }
        }
    }

    fn bufinfo(&self) -> [u32; 4] {
        match self {
            Self::Raw { bytes, .. } => [bytes.len() as u32, 0, 0, 0],
            Self::Structured { stride, count, .. } => [*count, *stride as u32, 0, 0],
            Self::TypedBuffer { count, .. } => [*count, 0, 0, 0],
            Self::Texture2D { .. } => [0; 4],
        }
    }

    fn resinfo(&self, mip: u32) -> [u32; 4] {
        let Self::Texture2D {
            mip_count,
            layer_count,
            is_array,
            mips,
            ..
        } = self
        else {
            return [0; 4];
        };
        if mip >= *mip_count {
            return [0, 0, 0, *mip_count];
        }
        let m = &mips[mip as usize];
        [
            m.width,
            m.height,
            if *is_array { *layer_count } else { 0 },
            *mip_count,
        ]
    }

    fn verify_commit(&self) -> Result<(), i32> {
        match self {
            Self::Raw {
                resource,
                byte_offset,
                bytes,
            }
            | Self::Structured {
                resource,
                byte_offset,
                bytes,
                ..
            }
            | Self::TypedBuffer {
                resource,
                byte_offset,
                bytes,
                ..
            } => access::<Resource, _>(*resource, |r| {
                let s = &r.subs[0];
                if s.busy() || !s.available(true) || byte_offset + bytes.len() > s.size as usize {
                    return Err(INVALID);
                }
                Ok(())
            })
            .ok_or(INVALID)?,
            Self::Texture2D {
                resource,
                codec,
                mips,
                ..
            } => access::<Resource, _>(*resource, |r| {
                for m in mips {
                    let s = r.subs.get(m.sub_idx as usize).ok_or(INVALID)?;
                    if s.busy()
                        || !s.available(true)
                        || s.dims[0] != m.width
                        || s.dims[1] != m.height
                        || r.layout.bytes as usize != codec.size
                    {
                        return Err(INVALID);
                    }
                }
                Ok(())
            })
            .ok_or(INVALID)?,
        }
    }

    fn commit(&self) {
        match self {
            Self::Raw {
                resource,
                byte_offset,
                bytes,
            }
            | Self::Structured {
                resource,
                byte_offset,
                bytes,
                ..
            }
            | Self::TypedBuffer {
                resource,
                byte_offset,
                bytes,
                ..
            } => {
                access::<Resource, _>(*resource, |r| {
                    let s = &r.subs[0];
                    if !bytes.is_empty() {
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                bytes.as_ptr(),
                                (s.addr() + *byte_offset) as *mut u8,
                                bytes.len(),
                            );
                        }
                    }
                });
            }
            Self::Texture2D {
                resource,
                codec,
                mips,
                ..
            } => {
                access::<Resource, _>(*resource, |r| {
                    for m in mips {
                        let s = &r.subs[m.sub_idx as usize];
                        let row_bytes = m.width as usize * codec.size;
                        for y in 0..m.height as usize {
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    m.bytes.as_ptr().add(y * row_bytes),
                                    (s.addr() + y * s.row as usize) as *mut u8,
                                    row_bytes,
                                );
                            }
                        }
                        r.mark(m.sub_idx, [0, 0, m.width, m.height, 0, 1]);
                    }
                });
            }
        }
    }
}

fn decode_typed_element(slice: &[u8], codec: Codec, scalar: ScalarKind) -> [u32; 4] {
    let mut buf = [0u8; 16];
    buf[..slice.len()].copy_from_slice(slice);
    let raw = u128::from_le_bytes(buf);
    match scalar {
        ScalarKind::Float => codec.decode(raw).map(f32::to_bits),
        ScalarKind::Uint => codec.decode_int(raw, false),
        ScalarKind::Sint => codec.decode_int(raw, true),
    }
}

fn encode_typed_element(dst: &mut [u8], codec: Codec, scalar: ScalarKind, val: [u32; 4]) {
    let raw = match scalar {
        ScalarKind::Float => codec.encode(val.map(f32::from_bits)),
        ScalarKind::Uint => codec.encode_int(val, false),
        ScalarKind::Sint => codec.encode_int(val, true),
    };
    dst.copy_from_slice(&raw.to_le_bytes()[..dst.len()]);
}

fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
    bytes
        .get(off..off + 4)
        .map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn write_u32_le(bytes: &mut [u8], off: usize, val: u32) {
    if let Some(dst) = bytes.get_mut(off..off + 4) {
        dst.copy_from_slice(&val.to_le_bytes());
    }
}

fn read_raw_words(bytes: &[u8], byte_off: usize) -> [u32; 4] {
    if byte_off & 3 != 0 {
        return [0; 4];
    }
    std::array::from_fn(|l| {
        byte_off
            .checked_add(l * 4)
            .map_or(0, |o| read_u32_le(bytes, o))
    })
}

fn write_raw_words(bytes: &mut [u8], byte_off: usize, mask: u8, val: [u32; 4]) {
    if byte_off & 3 != 0 {
        return;
    }
    for (l, &word) in val.iter().enumerate() {
        if mask & (1 << l) != 0 {
            if let Some(o) = byte_off.checked_add(l * 4) {
                write_u32_le(bytes, o, word);
            }
        }
    }
}

fn read_structured_words(bytes: &[u8], stride: usize, elem: usize, member: usize) -> [u32; 4] {
    if member & 3 != 0 {
        return [0; 4];
    }
    let Some(base) = elem.checked_mul(stride) else {
        return [0; 4];
    };
    let elem_end = base.saturating_add(stride).min(bytes.len());
    std::array::from_fn(|l| {
        let Some(pos) = base.checked_add(member).and_then(|v| v.checked_add(l * 4)) else {
            return 0;
        };
        if pos.saturating_add(4) <= elem_end {
            read_u32_le(bytes, pos)
        } else {
            0
        }
    })
}

fn write_structured_words(
    bytes: &mut [u8],
    stride: usize,
    elem: usize,
    member: usize,
    mask: u8,
    val: [u32; 4],
) {
    if member & 3 != 0 {
        return;
    }
    let Some(base) = elem.checked_mul(stride) else {
        return;
    };
    let elem_end = base.saturating_add(stride).min(bytes.len());
    for (l, &word) in val.iter().enumerate() {
        if mask & (1 << l) != 0 {
            if let Some(pos) = base.checked_add(member).and_then(|v| v.checked_add(l * 4)) {
                if pos.saturating_add(4) <= elem_end {
                    write_u32_le(bytes, pos, word);
                }
            }
        }
    }
}

fn apply_atomic_word(old: u32, op: u32, cmp: u32, val: u32) -> u32 {
    match op {
        OP_ATOMIC_AND => old & val,
        OP_ATOMIC_OR => old | val,
        OP_ATOMIC_XOR => old ^ val,
        OP_ATOMIC_IADD => old.wrapping_add(val),
        OP_ATOMIC_IMAX => (old as i32).max(val as i32) as u32,
        OP_ATOMIC_IMIN => (old as i32).min(val as i32) as u32,
        OP_ATOMIC_UMAX => old.max(val),
        OP_ATOMIC_UMIN => old.min(val),
        OP_ATOMIC_CMP_STORE => {
            if old == cmp {
                val
            } else {
                old
            }
        }
        _ => old,
    }
}

fn apply_atomic_raw(bytes: &mut [u8], byte_off: usize, op: u32, cmp: u32, val: u32) {
    if byte_off & 3 != 0 || byte_off.checked_add(4).is_none_or(|e| e > bytes.len()) {
        return;
    }
    let old = read_u32_le(bytes, byte_off);
    write_u32_le(bytes, byte_off, apply_atomic_word(old, op, cmp, val));
}

fn apply_atomic_structured(
    bytes: &mut [u8],
    stride: usize,
    elem: usize,
    member: usize,
    op: u32,
    cmp: u32,
    val: u32,
) {
    if member & 3 != 0 || member.saturating_add(4) > stride {
        return;
    }
    let Some(pos) = elem.checked_mul(stride).and_then(|b| b.checked_add(member)) else {
        return;
    };
    apply_atomic_raw(bytes, pos, op, cmp, val);
}

// ---------------------------------------------------------------------------
// Thread & Threadgroup Execution Engine
// ---------------------------------------------------------------------------

struct ExecEnv {
    cbs: HashMap<u32, Vec<u8>>,
    srvs: HashMap<u32, StagedView>,
    uavs: HashMap<u32, StagedView>,
    tgsm: HashMap<u32, (Option<u32>, Vec<u8>)>,
}

enum BlockKind {
    Loop { start: usize, end: usize },
    Switch { end: usize },
}

enum StepOutcome {
    Done,
    Barrier(usize),
}

struct Thread {
    temps: Vec<[u32; 4]>,
    x_temps: HashMap<u32, Vec<[u32; 4]>>,
    dispatch_id: [u32; 4],
    group_id: [u32; 4],
    thread_id: [u32; 4],
    flat_id: u32,
    pc: usize,
    call_stack: Vec<(usize, usize)>,
    blocks: Vec<BlockKind>,
    steps: usize,
}

impl Thread {
    fn new(prog: &Program, group_id: [u32; 3], thread_id: [u32; 3]) -> Self {
        let mut x_temps = HashMap::new();
        for (&id, &len) in &prog.x_temps {
            x_temps.insert(id, vec![[0u32; 4]; len]);
        }
        let dispatch_id = [
            group_id[0] * prog.group[0] + thread_id[0],
            group_id[1] * prog.group[1] + thread_id[1],
            group_id[2] * prog.group[2] + thread_id[2],
            0,
        ];
        let flat_id =
            thread_id[2] * prog.group[0] * prog.group[1] + thread_id[1] * prog.group[0] + thread_id[0];
        Self {
            temps: vec![[0u32; 4]; prog.temps.max(1)],
            x_temps,
            dispatch_id,
            group_id: [group_id[0], group_id[1], group_id[2], 0],
            thread_id: [thread_id[0], thread_id[1], thread_id[2], 0],
            flat_id,
            pc: 0,
            call_stack: Vec::new(),
            blocks: Vec::new(),
            steps: 0,
        }
    }

    fn run_until_yield(&mut self, prog: &Program, env: &mut ExecEnv) -> Result<StepOutcome, i32> {
        while self.pc < prog.insns.len() {
            self.steps += 1;
            if self.steps > MAX_STEPS_PER_THREAD {
                return Err(E_FAIL);
            }
            let ins = &prog.insns[self.pc];
            let sat = (ins.token & SATURATE_BIT) != 0;
            let cond_nz = (ins.token & COND_NZ_BIT) != 0;

            match ins.op {
                OP_NOP => self.pc += 1,
                OP_SYNC => {
                    let barrier_pc = self.pc;
                    self.pc += 1;
                    if ins.token & 0x0800 != 0 {
                        return Ok(StepOutcome::Barrier(barrier_pc));
                    }
                }
                OP_RET => {
                    if let Some((ret_pc, saved_blocks)) = self.call_stack.pop() {
                        self.blocks.truncate(saved_blocks);
                        self.pc = ret_pc;
                    } else {
                        return Ok(StepOutcome::Done);
                    }
                }
                OP_RETC => {
                    let c = self.read_src_u32(prog, env, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        if let Some((ret_pc, saved_blocks)) = self.call_stack.pop() {
                            self.blocks.truncate(saved_blocks);
                            self.pc = ret_pc;
                        } else {
                            return Ok(StepOutcome::Done);
                        }
                    } else {
                        self.pc += 1;
                    }
                }
                OP_CALL => {
                    let lbl = imm_slot(&ins.operands[0])?;
                    let &target = prog.labels.get(&lbl).ok_or(INVALID)?;
                    self.call_stack.push((self.pc + 1, self.blocks.len()));
                    self.pc = target + 1;
                }
                OP_CALLC => {
                    let c = self.read_src_u32(prog, env, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        let lbl = imm_slot(&ins.operands[1])?;
                        let &target = prog.labels.get(&lbl).ok_or(INVALID)?;
                        self.call_stack.push((self.pc + 1, self.blocks.len()));
                        self.pc = target + 1;
                    } else {
                        self.pc += 1;
                    }
                }
                OP_LABEL => return Ok(StepOutcome::Done),
                OP_IF => {
                    let c = self.read_src_u32(prog, env, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        self.pc += 1;
                    } else {
                        let &(false_pc, _) = prog.if_jumps.get(&self.pc).ok_or(INVALID)?;
                        self.pc = false_pc;
                    }
                }
                OP_ELSE => {
                    let &endif_pc = prog.else_jumps.get(&self.pc).ok_or(INVALID)?;
                    self.pc = endif_pc + 1;
                }
                OP_ENDIF => self.pc += 1,
                OP_LOOP => {
                    let &end = prog.loop_end.get(&self.pc).ok_or(INVALID)?;
                    self.blocks.push(BlockKind::Loop {
                        start: self.pc + 1,
                        end,
                    });
                    self.pc += 1;
                }
                OP_ENDLOOP => {
                    let &start = prog.end_to_loop.get(&self.pc).ok_or(INVALID)?;
                    self.pc = start + 1;
                }
                OP_BREAK => match self.blocks.pop() {
                    Some(BlockKind::Loop { end, .. } | BlockKind::Switch { end }) => {
                        self.pc = end + 1;
                    }
                    None => return Err(INVALID),
                },
                OP_BREAKC => {
                    let c = self.read_src_u32(prog, env, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        match self.blocks.pop() {
                            Some(BlockKind::Loop { end, .. } | BlockKind::Switch { end }) => {
                                self.pc = end + 1;
                            }
                            None => return Err(INVALID),
                        }
                    } else {
                        self.pc += 1;
                    }
                }
                OP_CONTINUE => {
                    while matches!(self.blocks.last(), Some(BlockKind::Switch { .. })) {
                        self.blocks.pop();
                    }
                    match self.blocks.last() {
                        Some(BlockKind::Loop { start, .. }) => self.pc = *start,
                        _ => return Err(INVALID),
                    }
                }
                OP_CONTINUEC => {
                    let c = self.read_src_u32(prog, env, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        while matches!(self.blocks.last(), Some(BlockKind::Switch { .. })) {
                            self.blocks.pop();
                        }
                        match self.blocks.last() {
                            Some(BlockKind::Loop { start, .. }) => self.pc = *start,
                            _ => return Err(INVALID),
                        }
                    } else {
                        self.pc += 1;
                    }
                }
                OP_SWITCH => {
                    let val = self.read_src_u32(prog, env, &ins.operands[0])[0];
                    let (cases, def, end) = prog.switch_map.get(&self.pc).ok_or(INVALID)?;
                    self.blocks.push(BlockKind::Switch { end: *end });
                    if let Some(&(_, target)) = cases.iter().find(|&&(v, _)| v == val) {
                        self.pc = target;
                    } else if let Some(d) = def {
                        self.pc = *d;
                    } else {
                        self.blocks.pop();
                        self.pc = end + 1;
                    }
                }
                OP_CASE | OP_DEFAULT => self.pc += 1,
                OP_ENDSWITCH => {
                    if matches!(self.blocks.last(), Some(BlockKind::Switch { .. })) {
                        self.blocks.pop();
                    }
                    self.pc += 1;
                }
                OP_MOV => {
                    let v = self.read_src_raw_with_fmod(prog, env, &ins.operands[1]);
                    self.write_dst_f_or_u(prog, env, &ins.operands[0], v, sat)?;
                    self.pc += 1;
                }
                OP_MOVC => {
                    let c = self.read_src_u32(prog, env, &ins.operands[1]);
                    let a = self.read_src_raw_with_fmod(prog, env, &ins.operands[2]);
                    let b = self.read_src_raw_with_fmod(prog, env, &ins.operands[3]);
                    let out = std::array::from_fn(|i| if c[i] != 0 { a[i] } else { b[i] });
                    self.write_dst_f_or_u(prog, env, &ins.operands[0], out, sat)?;
                    self.pc += 1;
                }
                OP_SWAPC => {
                    let c = self.read_src_u32(prog, env, &ins.operands[2]);
                    let a = self.read_src_raw_with_fmod(prog, env, &ins.operands[3]);
                    let b = self.read_src_raw_with_fmod(prog, env, &ins.operands[4]);
                    let d0 = std::array::from_fn(|i| if c[i] != 0 { b[i] } else { a[i] });
                    let d1 = std::array::from_fn(|i| if c[i] != 0 { a[i] } else { b[i] });
                    self.write_dst_u32(prog, env, &ins.operands[0], d0)?;
                    self.write_dst_u32(prog, env, &ins.operands[1], d1)?;
                    self.pc += 1;
                }
                // --- Float ALU ---
                OP_ADD => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] + b[i]),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_MUL => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] * b[i]),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_MAD => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    let c = self.read_src_f32(prog, env, &ins.operands[3]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] * b[i] + c[i]),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_DIV => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] / b[i]),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_DP2 => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    let d = a[0] * b[0] + a[1] * b[1];
                    self.write_dst_f32(prog, env, &ins.operands[0], [d; 4], sat)?;
                    self.pc += 1;
                }
                OP_DP3 => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
                    self.write_dst_f32(prog, env, &ins.operands[0], [d; 4], sat)?;
                    self.pc += 1;
                }
                OP_DP4 => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
                    self.write_dst_f32(prog, env, &ins.operands[0], [d; 4], sat)?;
                    self.pc += 1;
                }
                OP_MIN => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].min(b[i])),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_MAX => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].max(b[i])),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_FRC => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] - a[i].floor()),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_SQRT => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].sqrt()),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_RSQ => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| 1.0 / a[i].sqrt()),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_RCP => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| 1.0 / a[i]),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_EXP => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].exp2()),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_LOG => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].log2()),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_SINCOS => {
                    let a = self.read_src_f32(prog, env, &ins.operands[2]);
                    if ins.operands[0].reg_type != RT_NULL {
                        self.write_dst_f32(
                            prog,
                            env,
                            &ins.operands[0],
                            std::array::from_fn(|i| a[i].sin()),
                            sat,
                        )?;
                    }
                    if ins.operands[1].reg_type != RT_NULL {
                        self.write_dst_f32(
                            prog,
                            env,
                            &ins.operands[1],
                            std::array::from_fn(|i| a[i].cos()),
                            sat,
                        )?;
                    }
                    self.pc += 1;
                }
                OP_ROUND_NE => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].round_ties_even()),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_ROUND_NI => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].floor()),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_ROUND_PI => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].ceil()),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_ROUND_Z => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].trunc()),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_EQ => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] == b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                OP_NE => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] != b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                OP_LT => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] < b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                OP_GE => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    let b = self.read_src_f32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] >= b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                // --- Conversions ---
                OP_FTOI => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| (a[i] as i32) as u32),
                    )?;
                    self.pc += 1;
                }
                OP_FTOU => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] as u32),
                    )?;
                    self.pc += 1;
                }
                OP_ITOF => {
                    let a = self.read_src_i32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] as f32),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_UTOF => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] as f32),
                        sat,
                    )?;
                    self.pc += 1;
                }
                OP_F32TOF16 => {
                    let a = self.read_src_f32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| u32::from(f32_to_f16(a[i]))),
                    )?;
                    self.pc += 1;
                }
                OP_F16TOF32 => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    self.write_dst_f32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| f16_to_f32(a[i] as u16)),
                        sat,
                    )?;
                    self.pc += 1;
                }
                // --- Integer & Bitwise ALU ---
                OP_IADD => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].wrapping_add(b[i])),
                    )?;
                    self.pc += 1;
                }
                OP_INEG => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].wrapping_neg()),
                    )?;
                    self.pc += 1;
                }
                OP_IMAD | OP_UMAD => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    let c = self.read_src_u32(prog, env, &ins.operands[3]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].wrapping_mul(b[i]).wrapping_add(c[i])),
                    )?;
                    self.pc += 1;
                }
                OP_IMUL => {
                    let a = self.read_src_i32(prog, env, &ins.operands[2]);
                    let b = self.read_src_i32(prog, env, &ins.operands[3]);
                    let mut hi = [0u32; 4];
                    let mut lo = [0u32; 4];
                    for i in 0..4 {
                        let p = i64::from(a[i]) * i64::from(b[i]);
                        hi[i] = (p >> 32) as u32;
                        lo[i] = p as u32;
                    }
                    if ins.operands[0].reg_type != RT_NULL {
                        self.write_dst_u32(prog, env, &ins.operands[0], hi)?;
                    }
                    if ins.operands[1].reg_type != RT_NULL {
                        self.write_dst_u32(prog, env, &ins.operands[1], lo)?;
                    }
                    self.pc += 1;
                }
                OP_UMUL => {
                    let a = self.read_src_u32(prog, env, &ins.operands[2]);
                    let b = self.read_src_u32(prog, env, &ins.operands[3]);
                    let mut hi = [0u32; 4];
                    let mut lo = [0u32; 4];
                    for i in 0..4 {
                        let p = u64::from(a[i]) * u64::from(b[i]);
                        hi[i] = (p >> 32) as u32;
                        lo[i] = p as u32;
                    }
                    if ins.operands[0].reg_type != RT_NULL {
                        self.write_dst_u32(prog, env, &ins.operands[0], hi)?;
                    }
                    if ins.operands[1].reg_type != RT_NULL {
                        self.write_dst_u32(prog, env, &ins.operands[1], lo)?;
                    }
                    self.pc += 1;
                }
                OP_UDIV => {
                    let a = self.read_src_u32(prog, env, &ins.operands[2]);
                    let b = self.read_src_u32(prog, env, &ins.operands[3]);
                    let mut q = [0u32; 4];
                    let mut r = [0u32; 4];
                    for i in 0..4 {
                        if b[i] == 0 {
                            q[i] = u32::MAX;
                            r[i] = u32::MAX;
                        } else {
                            q[i] = a[i] / b[i];
                            r[i] = a[i] % b[i];
                        }
                    }
                    if ins.operands[0].reg_type != RT_NULL {
                        self.write_dst_u32(prog, env, &ins.operands[0], q)?;
                    }
                    if ins.operands[1].reg_type != RT_NULL {
                        self.write_dst_u32(prog, env, &ins.operands[1], r)?;
                    }
                    self.pc += 1;
                }
                OP_IMAX => {
                    let a = self.read_src_i32(prog, env, &ins.operands[1]);
                    let b = self.read_src_i32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].max(b[i]) as u32),
                    )?;
                    self.pc += 1;
                }
                OP_IMIN => {
                    let a = self.read_src_i32(prog, env, &ins.operands[1]);
                    let b = self.read_src_i32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].min(b[i]) as u32),
                    )?;
                    self.pc += 1;
                }
                OP_UMAX => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].max(b[i])),
                    )?;
                    self.pc += 1;
                }
                OP_UMIN => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].min(b[i])),
                    )?;
                    self.pc += 1;
                }
                OP_IEQ => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] == b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                OP_INE => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] != b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                OP_IGE => {
                    let a = self.read_src_i32(prog, env, &ins.operands[1]);
                    let b = self.read_src_i32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] >= b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                OP_ILT => {
                    let a = self.read_src_i32(prog, env, &ins.operands[1]);
                    let b = self.read_src_i32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] < b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                OP_UGE => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] >= b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                OP_ULT => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] < b[i] { u32::MAX } else { 0 }),
                    )?;
                    self.pc += 1;
                }
                OP_ISHL => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] << (b[i] & 0x1f)),
                    )?;
                    self.pc += 1;
                }
                OP_ISHR => {
                    let a = self.read_src_i32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| (a[i] >> (b[i] & 0x1f)) as u32),
                    )?;
                    self.pc += 1;
                }
                OP_USHR => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] >> (b[i] & 0x1f)),
                    )?;
                    self.pc += 1;
                }
                OP_AND => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] & b[i]),
                    )?;
                    self.pc += 1;
                }
                OP_OR => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] | b[i]),
                    )?;
                    self.pc += 1;
                }
                OP_XOR => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    let b = self.read_src_u32(prog, env, &ins.operands[2]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i] ^ b[i]),
                    )?;
                    self.pc += 1;
                }
                OP_NOT => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| !a[i]),
                    )?;
                    self.pc += 1;
                }
                OP_COUNTBITS => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].count_ones()),
                    )?;
                    self.pc += 1;
                }
                OP_FIRSTBIT_HI => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] == 0 { u32::MAX } else { a[i].leading_zeros() }),
                    )?;
                    self.pc += 1;
                }
                OP_FIRSTBIT_LO => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| if a[i] == 0 { u32::MAX } else { a[i].trailing_zeros() }),
                    )?;
                    self.pc += 1;
                }
                OP_FIRSTBIT_SHI => {
                    let a = self.read_src_i32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| {
                            let u = if a[i] < 0 { !(a[i] as u32) } else { a[i] as u32 };
                            if u == 0 { u32::MAX } else { u.leading_zeros() }
                        }),
                    )?;
                    self.pc += 1;
                }
                OP_BFREV => {
                    let a = self.read_src_u32(prog, env, &ins.operands[1]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| a[i].reverse_bits()),
                    )?;
                    self.pc += 1;
                }
                OP_UBFE => {
                    let w = self.read_src_u32(prog, env, &ins.operands[1]);
                    let o = self.read_src_u32(prog, env, &ins.operands[2]);
                    let v = self.read_src_u32(prog, env, &ins.operands[3]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| {
                            let width = w[i] & 0x1f;
                            let off = o[i] & 0x1f;
                            if width == 0 {
                                0
                            } else if width + off < 32 {
                                (v[i] << (32 - width - off)) >> (32 - width)
                            } else {
                                v[i] >> off
                            }
                        }),
                    )?;
                    self.pc += 1;
                }
                OP_IBFE => {
                    let w = self.read_src_u32(prog, env, &ins.operands[1]);
                    let o = self.read_src_u32(prog, env, &ins.operands[2]);
                    let v = self.read_src_i32(prog, env, &ins.operands[3]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| {
                            let width = w[i] & 0x1f;
                            let off = o[i] & 0x1f;
                            if width == 0 {
                                0
                            } else if width + off < 32 {
                                ((v[i] << (32 - width - off)) >> (32 - width)) as u32
                            } else {
                                (v[i] >> off) as u32
                            }
                        }),
                    )?;
                    self.pc += 1;
                }
                OP_BFI => {
                    let w = self.read_src_u32(prog, env, &ins.operands[1]);
                    let o = self.read_src_u32(prog, env, &ins.operands[2]);
                    let ins_v = self.read_src_u32(prog, env, &ins.operands[3]);
                    let base = self.read_src_u32(prog, env, &ins.operands[4]);
                    self.write_dst_u32(
                        prog,
                        env,
                        &ins.operands[0],
                        std::array::from_fn(|i| {
                            let width = w[i] & 0x1f;
                            let off = o[i] & 0x1f;
                            let bitmask = (((1u64 << width) - 1) as u32).wrapping_shl(off);
                            ((ins_v[i].wrapping_shl(off)) & bitmask) | (base[i] & !bitmask)
                        }),
                    )?;
                    self.pc += 1;
                }
                // --- Memory & Resource Instructions ---
                OP_LD | OP_LD_UAV_TYPED => {
                    let coord = self.read_src_u32(prog, env, &ins.operands[1]);
                    let slot = imm_slot(&ins.operands[2])?;
                    let sw = ins.operands[2].swizzle_4();
                    let raw = if ins.op == OP_LD {
                        env.srvs
                            .get(&slot)
                            .map_or([0; 4], |v| v.read_typed(coord, ins.tex_offset, true))
                    } else {
                        env.uavs
                            .get(&slot)
                            .map_or([0; 4], |v| v.read_typed(coord, [0; 3], false))
                    };
                    let swizzled = [
                        raw[sw[0] as usize],
                        raw[sw[1] as usize],
                        raw[sw[2] as usize],
                        raw[sw[3] as usize],
                    ];
                    self.write_dst_u32(prog, env, &ins.operands[0], swizzled)?;
                    self.pc += 1;
                }
                OP_STORE_UAV_TYPED => {
                    let slot = imm_slot(&ins.operands[0])?;
                    let coord = self.read_src_u32(prog, env, &ins.operands[1]);
                    let val = self.read_src_u32(prog, env, &ins.operands[2]);
                    if let Some(uav) = env.uavs.get_mut(&slot) {
                        uav.write_typed(coord, val);
                    }
                    self.pc += 1;
                }
                OP_LD_RAW => {
                    let byte_off = self.read_src_u32(prog, env, &ins.operands[1])[0] as usize;
                    let slot = imm_slot(&ins.operands[2])?;
                    let sw = ins.operands[2].swizzle_4();
                    let raw = match ins.operands[2].reg_type {
                        RT_RESOURCE => env.srvs.get(&slot).map_or([0; 4], |v| v.read_raw(byte_off)),
                        RT_UAV => env.uavs.get(&slot).map_or([0; 4], |v| v.read_raw(byte_off)),
                        RT_TGSM => env
                            .tgsm
                            .get(&slot)
                            .map_or([0; 4], |(_, b)| read_raw_words(b, byte_off)),
                        _ => return Err(INVALID),
                    };
                    let swizzled = [
                        raw[sw[0] as usize],
                        raw[sw[1] as usize],
                        raw[sw[2] as usize],
                        raw[sw[3] as usize],
                    ];
                    self.write_dst_u32(prog, env, &ins.operands[0], swizzled)?;
                    self.pc += 1;
                }
                OP_STORE_RAW => {
                    let slot = imm_slot(&ins.operands[0])?;
                    let mask = ins.operands[0].write_mask();
                    let byte_off = self.read_src_u32(prog, env, &ins.operands[1])[0] as usize;
                    let val = self.read_src_u32(prog, env, &ins.operands[2]);
                    match ins.operands[0].reg_type {
                        RT_UAV => {
                            if let Some(uav) = env.uavs.get_mut(&slot) {
                                uav.write_raw(byte_off, mask, val);
                            }
                        }
                        RT_TGSM => {
                            if let Some((_, b)) = env.tgsm.get_mut(&slot) {
                                write_raw_words(b, byte_off, mask, val);
                            }
                        }
                        _ => return Err(INVALID),
                    }
                    self.pc += 1;
                }
                OP_LD_STRUCTURED => {
                    let elem = self.read_src_u32(prog, env, &ins.operands[1])[0] as usize;
                    let member = self.read_src_u32(prog, env, &ins.operands[2])[0] as usize;
                    let slot = imm_slot(&ins.operands[3])?;
                    let sw = ins.operands[3].swizzle_4();
                    let raw = match ins.operands[3].reg_type {
                        RT_RESOURCE => env
                            .srvs
                            .get(&slot)
                            .map_or([0; 4], |v| v.read_structured(elem, member)),
                        RT_UAV => env
                            .uavs
                            .get(&slot)
                            .map_or([0; 4], |v| v.read_structured(elem, member)),
                        RT_TGSM => env.tgsm.get(&slot).map_or([0; 4], |(stride, b)| {
                            read_structured_words(b, stride.unwrap_or(0) as usize, elem, member)
                        }),
                        _ => return Err(INVALID),
                    };
                    let swizzled = [
                        raw[sw[0] as usize],
                        raw[sw[1] as usize],
                        raw[sw[2] as usize],
                        raw[sw[3] as usize],
                    ];
                    self.write_dst_u32(prog, env, &ins.operands[0], swizzled)?;
                    self.pc += 1;
                }
                OP_STORE_STRUCTURED => {
                    let slot = imm_slot(&ins.operands[0])?;
                    let mask = ins.operands[0].write_mask();
                    let elem = self.read_src_u32(prog, env, &ins.operands[1])[0] as usize;
                    let member = self.read_src_u32(prog, env, &ins.operands[2])[0] as usize;
                    let val = self.read_src_u32(prog, env, &ins.operands[3]);
                    match ins.operands[0].reg_type {
                        RT_UAV => {
                            if let Some(uav) = env.uavs.get_mut(&slot) {
                                uav.write_structured(elem, member, mask, val);
                            }
                        }
                        RT_TGSM => {
                            if let Some((stride, b)) = env.tgsm.get_mut(&slot) {
                                write_structured_words(
                                    b,
                                    stride.unwrap_or(0) as usize,
                                    elem,
                                    member,
                                    mask,
                                    val,
                                );
                            }
                        }
                        _ => return Err(INVALID),
                    }
                    self.pc += 1;
                }
                OP_BUFINFO => {
                    let slot = imm_slot(&ins.operands[1])?;
                    let sw = ins.operands[1].swizzle_4();
                    let raw = match ins.operands[1].reg_type {
                        RT_RESOURCE => env.srvs.get(&slot).map_or([0; 4], StagedView::bufinfo),
                        RT_UAV => env.uavs.get(&slot).map_or([0; 4], StagedView::bufinfo),
                        _ => return Err(INVALID),
                    };
                    let swizzled = [
                        raw[sw[0] as usize],
                        raw[sw[1] as usize],
                        raw[sw[2] as usize],
                        raw[sw[3] as usize],
                    ];
                    self.write_dst_u32(prog, env, &ins.operands[0], swizzled)?;
                    self.pc += 1;
                }
                OP_RESINFO => {
                    let mip = self.read_src_u32(prog, env, &ins.operands[1])[0];
                    let slot = imm_slot(&ins.operands[2])?;
                    let sw = ins.operands[2].swizzle_4();
                    let raw = match ins.operands[2].reg_type {
                        RT_RESOURCE => env.srvs.get(&slot).map_or([0; 4], |v| v.resinfo(mip)),
                        RT_UAV => env.uavs.get(&slot).map_or([0; 4], |v| v.resinfo(mip)),
                        _ => return Err(INVALID),
                    };
                    let mode = (ins.token >> 11) & 3;
                    let converted: [u32; 4] = match mode {
                        2 => raw,
                        1 => std::array::from_fn(|i| {
                            if raw[i] == 0 {
                                0.0f32.to_bits()
                            } else {
                                (1.0f32 / raw[i] as f32).to_bits()
                            }
                        }),
                        0 => std::array::from_fn(|i| (raw[i] as f32).to_bits()),
                        _ => return Err(INVALID),
                    };
                    let swizzled = [
                        converted[sw[0] as usize],
                        converted[sw[1] as usize],
                        converted[sw[2] as usize],
                        converted[sw[3] as usize],
                    ];
                    self.write_dst_u32(prog, env, &ins.operands[0], swizzled)?;
                    self.pc += 1;
                }
                OP_ATOMIC_AND
                | OP_ATOMIC_OR
                | OP_ATOMIC_XOR
                | OP_ATOMIC_CMP_STORE
                | OP_ATOMIC_IADD
                | OP_ATOMIC_IMAX
                | OP_ATOMIC_IMIN
                | OP_ATOMIC_UMAX
                | OP_ATOMIC_UMIN => {
                    let slot = imm_slot(&ins.operands[0])?;
                    let addr = self.read_src_u32(prog, env, &ins.operands[1]);
                    let (cmp, val) = if ins.op == OP_ATOMIC_CMP_STORE {
                        (
                            self.read_src_u32(prog, env, &ins.operands[2])[0],
                            self.read_src_u32(prog, env, &ins.operands[3])[0],
                        )
                    } else {
                        (0, self.read_src_u32(prog, env, &ins.operands[2])[0])
                    };
                    match ins.operands[0].reg_type {
                        RT_UAV => {
                            if let Some(uav) = env.uavs.get_mut(&slot) {
                                uav.atomic_op(ins.op, addr, cmp, val);
                            }
                        }
                        RT_TGSM => {
                            if let Some((stride, b)) = env.tgsm.get_mut(&slot) {
                                if let Some(s) = *stride {
                                    apply_atomic_structured(
                                        b,
                                        s as usize,
                                        addr[0] as usize,
                                        addr[1] as usize,
                                        ins.op,
                                        cmp,
                                        val,
                                    );
                                } else {
                                    apply_atomic_raw(b, addr[0] as usize, ins.op, cmp, val);
                                }
                            }
                        }
                        _ => return Err(INVALID),
                    }
                    self.pc += 1;
                }
                _ => return Err(NOT_AVAILABLE),
            }
        }
        Ok(StepOutcome::Done)
    }

    fn resolve_idx(&self, prog: &Program, env: &ExecEnv, idx: &RegIndex) -> Result<u32, i32> {
        match idx {
            RegIndex::Imm(v) => Ok(*v),
            RegIndex::Rel { offset, addr } => {
                let v = self.read_src_u32(prog, env, addr)[0];
                Ok(v.wrapping_add(offset.unwrap_or(0)))
            }
        }
    }

    fn read_operand_base(&self, prog: &Program, env: &ExecEnv, opnd: &Operand) -> [u32; 4] {
        match opnd.reg_type {
            RT_IMMCONST => {
                if opnd.imm_u32.len() == 1 {
                    [opnd.imm_u32[0]; 4]
                } else if opnd.imm_u32.len() >= 4 {
                    [
                        opnd.imm_u32[0],
                        opnd.imm_u32[1],
                        opnd.imm_u32[2],
                        opnd.imm_u32[3],
                    ]
                } else {
                    [0; 4]
                }
            }
            RT_TEMP => {
                let r = opnd
                    .indices
                    .first()
                    .and_then(|i| self.resolve_idx(prog, env, i).ok())
                    .unwrap_or(0) as usize;
                self.temps.get(r).copied().unwrap_or([0; 4])
            }
            RT_INDEXABLE_TEMP => {
                let id = opnd
                    .indices
                    .first()
                    .and_then(|i| self.resolve_idx(prog, env, i).ok())
                    .unwrap_or(0);
                let elem = opnd
                    .indices
                    .get(1)
                    .and_then(|i| self.resolve_idx(prog, env, i).ok())
                    .unwrap_or(0) as usize;
                self.x_temps
                    .get(&id)
                    .and_then(|v| v.get(elem))
                    .copied()
                    .unwrap_or([0; 4])
            }
            RT_CONSTBUFFER => {
                let slot = opnd
                    .indices
                    .first()
                    .and_then(|i| self.resolve_idx(prog, env, i).ok())
                    .unwrap_or(0);
                let vec_idx = opnd
                    .indices
                    .get(1)
                    .and_then(|i| self.resolve_idx(prog, env, i).ok())
                    .unwrap_or(0);
                let Some(bytes) = env.cbs.get(&slot) else {
                    return [0; 4];
                };
                let Some(off) = (vec_idx as usize).checked_mul(16) else {
                    return [0; 4];
                };
                std::array::from_fn(|l| read_u32_le(bytes, off + l * 4))
            }
            RT_IMMCONSTBUFFER => {
                let idx = opnd
                    .indices
                    .first()
                    .and_then(|i| self.resolve_idx(prog, env, i).ok())
                    .unwrap_or(0) as usize;
                prog.icb.get(idx).copied().unwrap_or([0; 4])
            }
            RT_THREAD_ID => self.dispatch_id,
            RT_THREAD_GROUP_ID => self.group_id,
            RT_THREAD_ID_IN_GROUP => self.thread_id,
            RT_THREAD_ID_IN_GROUP_FLATTENED => [self.flat_id, 0, 0, 0],
            _ => [0; 4],
        }
    }

    fn read_src_u32(&self, prog: &Program, env: &ExecEnv, opnd: &Operand) -> [u32; 4] {
        let base = self.read_operand_base(prog, env, opnd);
        let sw = opnd.swizzle_4();
        let mut out = [
            base[sw[0] as usize],
            base[sw[1] as usize],
            base[sw[2] as usize],
            base[sw[3] as usize],
        ];
        match opnd.src_modifier() {
            1 => {
                for x in &mut out {
                    *x = (*x as i32).wrapping_neg() as u32;
                }
            }
            2 => {
                for x in &mut out {
                    *x = (*x as i32).wrapping_abs() as u32;
                }
            }
            3 => {
                for x in &mut out {
                    *x = (*x as i32).wrapping_abs().wrapping_neg() as u32;
                }
            }
            _ => {}
        }
        out
    }

    fn read_src_i32(&self, prog: &Program, env: &ExecEnv, opnd: &Operand) -> [i32; 4] {
        self.read_src_u32(prog, env, opnd).map(|u| u as i32)
    }

    fn read_src_f32(&self, prog: &Program, env: &ExecEnv, opnd: &Operand) -> [f32; 4] {
        let base = self.read_operand_base(prog, env, opnd);
        let sw = opnd.swizzle_4();
        let mut out = [
            f32::from_bits(base[sw[0] as usize]),
            f32::from_bits(base[sw[1] as usize]),
            f32::from_bits(base[sw[2] as usize]),
            f32::from_bits(base[sw[3] as usize]),
        ];
        match opnd.src_modifier() {
            1 => {
                for x in &mut out {
                    *x = -*x;
                }
            }
            2 => {
                for x in &mut out {
                    *x = x.abs();
                }
            }
            3 => {
                for x in &mut out {
                    *x = -x.abs();
                }
            }
            _ => {}
        }
        out
    }

    fn read_src_raw_with_fmod(&self, prog: &Program, env: &ExecEnv, opnd: &Operand) -> [u32; 4] {
        if opnd.src_modifier() != 0 {
            self.read_src_f32(prog, env, opnd).map(f32::to_bits)
        } else {
            let base = self.read_operand_base(prog, env, opnd);
            let sw = opnd.swizzle_4();
            [
                base[sw[0] as usize],
                base[sw[1] as usize],
                base[sw[2] as usize],
                base[sw[3] as usize],
            ]
        }
    }

    fn write_dst_f_or_u(
        &mut self,
        prog: &Program,
        env: &ExecEnv,
        dst: &Operand,
        vals: [u32; 4],
        sat: bool,
    ) -> Result<(), i32> {
        if sat {
            let clamped = std::array::from_fn(|i| {
                let f = f32::from_bits(vals[i]);
                if f.is_nan() { 0.0f32 } else { f.clamp(0.0, 1.0) }.to_bits()
            });
            self.write_dst_u32(prog, env, dst, clamped)
        } else {
            self.write_dst_u32(prog, env, dst, vals)
        }
    }

    fn write_dst_f32(
        &mut self,
        prog: &Program,
        env: &ExecEnv,
        dst: &Operand,
        vals: [f32; 4],
        sat: bool,
    ) -> Result<(), i32> {
        let bits = std::array::from_fn(|i| {
            let v = if sat {
                if vals[i].is_nan() {
                    0.0
                } else {
                    vals[i].clamp(0.0, 1.0)
                }
            } else {
                vals[i]
            };
            v.to_bits()
        });
        self.write_dst_u32(prog, env, dst, bits)
    }

    fn write_dst_u32(
        &mut self,
        prog: &Program,
        env: &ExecEnv,
        dst: &Operand,
        vals: [u32; 4],
    ) -> Result<(), i32> {
        if dst.reg_type == RT_NULL {
            return Ok(());
        }
        let mask = dst.write_mask();
        match dst.reg_type {
            RT_TEMP => {
                let idx0 = dst.indices.first().ok_or(INVALID)?;
                let r = self.resolve_idx(prog, env, idx0)? as usize;
                if r >= 4096 {
                    return Err(INVALID);
                }
                if r >= self.temps.len() {
                    self.temps.resize(r + 1, [0; 4]);
                }
                let target = &mut self.temps[r];
                for (i, &val) in vals.iter().enumerate() {
                    if mask & (1 << i) != 0 {
                        target[i] = val;
                    }
                }
                Ok(())
            }
            RT_INDEXABLE_TEMP => {
                let id = self.resolve_idx(prog, env, dst.indices.first().ok_or(INVALID)?)?;
                let elem = self.resolve_idx(prog, env, dst.indices.get(1).ok_or(INVALID)?)? as usize;
                if let Some(arr) = self.x_temps.get_mut(&id) {
                    if let Some(target) = arr.get_mut(elem) {
                        for (i, &val) in vals.iter().enumerate() {
                            if mask & (1 << i) != 0 {
                                target[i] = val;
                            }
                        }
                    }
                }
                Ok(())
            }
            _ => Err(INVALID),
        }
    }
}

fn run_group(prog: &Program, env: &mut ExecEnv, group_id: [u32; 3]) -> Result<(), i32> {
    env.tgsm.clear();
    for (&id, decl) in &prog.tgsm {
        env.tgsm.insert(id, (decl.stride, vec![0u8; decl.bytes]));
    }
    let [gx, gy, gz] = prog.group;
    if !prog.has_barrier {
        for tz in 0..gz {
            for ty in 0..gy {
                for tx in 0..gx {
                    let mut thread = Thread::new(prog, group_id, [tx, ty, tz]);
                    match thread.run_until_yield(prog, env)? {
                        StepOutcome::Done => {}
                        StepOutcome::Barrier(_) => return Err(INVALID),
                    }
                }
            }
        }
        return Ok(());
    }

    let total = (gx * gy * gz) as usize;
    let mut threads = Vec::with_capacity(total);
    for tz in 0..gz {
        for ty in 0..gy {
            for tx in 0..gx {
                threads.push(Thread::new(prog, group_id, [tx, ty, tz]));
            }
        }
    }
    loop {
        let mut barrier_pc: Option<usize> = None;
        let mut done_count = 0usize;
        for thread in &mut threads {
            match thread.run_until_yield(prog, env)? {
                StepOutcome::Done => done_count += 1,
                StepOutcome::Barrier(pc) => match barrier_pc {
                    None => barrier_pc = Some(pc),
                    Some(prev) if prev == pc => {}
                    Some(_) => return Err(INVALID),
                },
            }
        }
        if done_count == threads.len() {
            return Ok(());
        }
        if done_count != 0 || barrier_pc.is_none() {
            // Non-uniform barrier: some threads exited while others synced.
            return Err(INVALID);
        }
    }
}

// ---------------------------------------------------------------------------
// Dispatch Entry Points & Pipeline Validation
// ---------------------------------------------------------------------------

enum Arguments {
    Direct([u32; 3]),
    Indirect { buffer: Owned, offset: u32 },
}

impl Arguments {
    fn read(&self, device: usize) -> Result<[u32; 3], i32> {
        match self {
            Self::Direct(dims) => Ok(*dims),
            Self::Indirect { buffer, offset } => {
                if offset % 4 != 0 {
                    return Err(INVALID);
                }
                access::<Resource, _>(buffer.key(), |r| {
                    if r.device != device
                        || r.texture()
                        || r.desc.bind & WINED3D_BIND_INDIRECT_BUFFER == 0
                    {
                        return Err(INVALID);
                    }
                    let s = &r.subs[0];
                    let end = (*offset as usize).checked_add(12).ok_or(INVALID)?;
                    if s.busy() || !s.available(false) || end > s.size as usize {
                        return Err(INVALID);
                    }
                    Ok(unsafe { ((s.addr() + *offset as usize) as *const [u32; 3]).read_unaligned() })
                })
                .ok_or(INVALID)?
            }
        }
    }
}

fn execute(device: usize, p: &Pipeline, args: &Arguments) -> Result<(), i32> {
    let [dx, dy, dz] = args.read(device)?;
    if dx > MAX_GROUPS_PER_DIM || dy > MAX_GROUPS_PER_DIM || dz > MAX_GROUPS_PER_DIM {
        return Err(INVALID);
    }
    if dx == 0 || dy == 0 || dz == 0 || !predicate_allows(p) {
        return Ok(());
    }
    let cs_handle = p.bindings.handle(Slot::Shader(5));
    if cs_handle == 0 {
        return Ok(());
    }
    let code = access::<Shader, _>(cs_handle, |s| {
        (s.device == device && s.kind == 5).then(|| s.code.clone())
    })
    .flatten()
    .ok_or(INVALID)?;
    let prog = Program::parse(&code)?;

    let group_threads =
        u64::from(prog.group[0]) * u64::from(prog.group[1]) * u64::from(prog.group[2]);
    let groups = u64::from(dx)
        .checked_mul(u64::from(dy))
        .and_then(|v| v.checked_mul(u64::from(dz)))
        .ok_or(E_OUTOFMEMORY)?;
    let invocations = groups.checked_mul(group_threads).ok_or(E_OUTOFMEMORY)?;
    if invocations > MAX_INVOCATIONS {
        return Err(E_OUTOFMEMORY);
    }

    // Stage constant buffers, SRVs, and UAVs before executing any thread.
    let mut cbs = HashMap::new();
    for (&slot, &vectors) in &prog.cbs {
        let Some(b) = p.bindings.get(Slot::Constant(5, slot)) else {
            continue;
        };
        if b.handle == 0 {
            continue;
        }
        let max_bytes = (vectors as usize).saturating_mul(16);
        let bytes = access::<Resource, _>(b.handle, |r| {
            if r.device != device || r.texture() || r.desc.bind & 4 == 0 {
                return Err(INVALID);
            }
            let s = &r.subs[0];
            if s.busy() || !s.available(false) {
                return Err(INVALID);
            }
            let start = (b.args[0] as usize).min(s.size as usize);
            let avail = s.size as usize - start;
            let len = (b.args[1] as usize).min(avail).min(max_bytes);
            let mut buf = vec![0u8; len];
            if len != 0 {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        (s.addr() + start) as *const u8,
                        buf.as_mut_ptr(),
                        len,
                    );
                }
            }
            Ok(buf)
        })
        .ok_or(INVALID)??;
        cbs.insert(slot, bytes);
    }

    let mut srv_claims = Vec::new();
    let mut srvs = HashMap::new();
    for (&slot, &kind) in &prog.srvs {
        let Some(b) = p.bindings.get(Slot::ResourceView(5, slot)) else {
            continue;
        };
        if b.handle == 0 {
            continue;
        }
        let info = b.view.ok_or(INVALID)?;
        let staged = stage_view(device, info, kind, false, &mut srv_claims)?;
        srvs.insert(slot, staged);
    }

    let mut uav_claims = Vec::new();
    let mut uavs = HashMap::new();
    for (&slot, &kind) in &prog.uavs {
        let Some(b) = p.bindings.get(Slot::Unordered(1, slot)) else {
            continue;
        };
        if b.handle == 0 {
            continue;
        }
        let info = b.view.ok_or(INVALID)?;
        let mut slot_claims = Vec::new();
        let staged = stage_view(device, info, kind, true, &mut slot_claims)?;
        for &c in &slot_claims {
            if uav_claims.iter().any(|&prev| c.overlaps(prev))
                || srv_claims.iter().any(|&src| c.overlaps(src))
            {
                return Err(INVALID);
            }
        }
        uav_claims.extend(slot_claims);
        uavs.insert(slot, staged);
    }

    let mut env = ExecEnv {
        cbs,
        srvs,
        uavs,
        tgsm: HashMap::new(),
    };
    for gz in 0..dz {
        for gy in 0..dy {
            for gx in 0..dx {
                run_group(&prog, &mut env, [gx, gy, gz])?;
            }
        }
    }

    for staged in env.uavs.values() {
        staged.verify_commit()?;
    }
    for staged in env.uavs.values() {
        staged.commit();
    }
    Statistics {
        compute: invocations,
        ..Default::default()
    }
    .publish(device);
    Ok(())
}

fn dispatch(ctx: usize, args: Arguments) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    let Some(p) = pipeline(ctx, |p| p.clone()) else {
        return;
    };
    let hr = submit(ctx, move || match execute(device, &p, &args) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    });
    if hr < 0 {
        log::warn!(
            "WineD3D CPU compute dispatch rejected ({hr:#x}), shader or bindings outside NO3D compute capabilities"
        );
    }
}

pub unsafe extern "win64" fn wined3d_device_context_dispatch(
    ctx: usize,
    x: u32,
    y: u32,
    z: u32,
) {
    dispatch(ctx, Arguments::Direct([x, y, z]));
}

pub unsafe extern "win64" fn wined3d_device_context_dispatch_indirect(
    ctx: usize,
    buffer: usize,
    offset: u32,
) {
    let Some(buffer) = Owned::acquire::<Resource>(buffer) else {
        log::warn!("wined3d_device_context_dispatch_indirect: invalid buffer handle {buffer:#x}");
        return;
    };
    dispatch(ctx, Arguments::Indirect { buffer, offset });
}
