//! SM 4/5 DXBC binary encoding: `SHDR`/`SHEX` instruction stream, `ISG1`/`OSG1`
//! signatures, `RD11` `RDEF` reflection chunk, and retail-signed DXBC container.

use super::types::{align_cb, ResKind, Type, TypeEnv};
use super::{Profile, Stage};
use crate::misc::d3dcompiler_47::dxbc::build_dxbc_container;

// ---------------------------------------------------------------------------
// SM 4/5 Operand helpers (matches D3D12TokenizedProgramFormat.hpp & native_dxbc)
// ---------------------------------------------------------------------------

pub(super) const REG_TEMP: u32 = 0;
pub(super) const REG_INPUT: u32 = 1;
pub(super) const REG_OUTPUT: u32 = 2;
pub(super) const REG_INDEXABLE_TEMP: u32 = 3;
pub(super) const REG_IMM32: u32 = 4;
pub(super) const REG_SAMPLER: u32 = 6;
pub(super) const REG_RESOURCE: u32 = 7;
pub(super) const REG_CB: u32 = 8;
pub(super) const REG_ICB: u32 = 9;
pub(super) const REG_PRIM_ID: u32 = 11;
pub(super) const REG_DEPTH: u32 = 12;
pub(super) const REG_NULL: u32 = 13;
pub(super) const REG_OUT_CP_ID: u32 = 22;
pub(super) const REG_VICP: u32 = 25;
pub(super) const REG_VOCP: u32 = 26;
pub(super) const REG_VPC: u32 = 27;
pub(super) const REG_VDOMAIN: u32 = 28;
pub(super) const REG_UAV: u32 = 30;
pub(super) const REG_TGSM: u32 = 31;
pub(super) const REG_DISPATCH_ID: u32 = 32;
pub(super) const REG_GROUP_ID: u32 = 33;
pub(super) const REG_THREAD_ID: u32 = 34;
pub(super) const REG_FLAT_ID: u32 = 36;
pub(super) const REG_GS_INST_ID: u32 = 37;

pub(super) const SWIZ_XYZW: [u8; 4] = [0, 1, 2, 3];

#[derive(Clone, Copy, Debug)]
pub(super) enum Mod {
    None,
    Neg,
    Abs,
}

fn op_token_base(kind: u32, sel: u32, dims: u32, repr0: u32, repr1: u32, ext: bool) -> u32 {
    sel | (kind << 12) | (dims << 20) | (repr0 << 22) | (repr1 << 25) | (u32::from(ext) << 31)
}

fn swiz_bits(s: [u8; 4]) -> u32 {
    2 | (1 << 2) | (u32::from(s[0]) << 4) | (u32::from(s[1]) << 6) | (u32::from(s[2]) << 8) | (u32::from(s[3]) << 10)
}

fn mask_bits(m: u8) -> u32 {
    2 | (u32::from(m & 15) << 4)
}

fn select1_bits(lane: u8) -> u32 {
    2 | (2 << 2) | (u32::from(lane & 3) << 4)
}

#[derive(Clone, Debug)]
pub(super) struct Opnd(pub Vec<u32>);

impl Opnd {
    fn push_mod(w: &mut Vec<u32>, m: Mod) {
        match m {
            Mod::None => {}
            Mod::Neg => w.push(1 | (1 << 6)),
            Mod::Abs => w.push(1 | (2 << 6)),
        }
    }

    pub(super) fn null() -> Self {
        Self(vec![op_token_base(REG_NULL, 0, 0, 0, 0, false)])
    }

    pub(super) fn depth_scalar() -> Self {
        Self(vec![op_token_base(REG_DEPTH, 1, 0, 0, 0, false)])
    }

    pub(super) fn sys0_scalar(kind: u32) -> Self {
        Self(vec![op_token_base(kind, 1, 0, 0, 0, false)])
    }

    pub(super) fn reg2_mask(kind: u32, idx0: u32, idx1: u32, mask: u8) -> Self {
        Self(vec![op_token_base(kind, mask_bits(mask), 2, 0, 0, false), idx0, idx1])
    }

    pub(super) fn reg2_swiz(kind: u32, idx0: u32, idx1: u32, swiz: [u8; 4]) -> Self {
        Self(vec![op_token_base(kind, swiz_bits(swiz), 2, 0, 0, false), idx0, idx1])
    }

    pub(super) fn xtemp_dst(slot: u32, base: u32, mask: u8, rel_temp: Option<(u32, u8)>) -> Self {
        let repr1 = if rel_temp.is_some() { 3 } else { 0 };
        let mut w = vec![op_token_base(REG_INDEXABLE_TEMP, mask_bits(mask), 2, 0, repr1, false), slot, base];
        if let Some((tr, tl)) = rel_temp {
            w.extend_from_slice(&Self::reg_sel1(REG_TEMP, tr, tl).0);
        }
        Self(w)
    }

    pub(super) fn xtemp_swiz(slot: u32, base: u32, swiz: [u8; 4], rel_temp: Option<(u32, u8)>) -> Self {
        let repr1 = if rel_temp.is_some() { 3 } else { 0 };
        let mut w = vec![op_token_base(REG_INDEXABLE_TEMP, swiz_bits(swiz), 2, 0, repr1, false), slot, base];
        if let Some((tr, tl)) = rel_temp {
            w.extend_from_slice(&Self::reg_sel1(REG_TEMP, tr, tl).0);
        }
        Self(w)
    }

    pub(super) fn sys0_mask(kind: u32, mask: u8) -> Self {
        Self(vec![op_token_base(kind, mask_bits(mask), 0, 0, 0, false)])
    }

    pub(super) fn sys0_swiz(kind: u32, swiz: [u8; 4]) -> Self {
        Self(vec![op_token_base(kind, swiz_bits(swiz), 0, 0, 0, false)])
    }

    pub(super) fn reg_none(kind: u32, idx: u32) -> Self {
        Self(vec![op_token_base(kind, 0, 1, 0, 0, false), idx])
    }

    pub(super) fn reg_mask(kind: u32, idx: u32, mask: u8) -> Self {
        Self(vec![op_token_base(kind, mask_bits(mask), 1, 0, 0, false), idx])
    }

    pub(super) fn reg_swiz(kind: u32, idx: u32, swiz: [u8; 4], m: Mod) -> Self {
        let mut w = vec![op_token_base(kind, swiz_bits(swiz), 1, 0, 0, !matches!(m, Mod::None))];
        Self::push_mod(&mut w, m);
        w.push(idx);
        Self(w)
    }

    pub(super) fn reg_sel1(kind: u32, idx: u32, lane: u8) -> Self {
        Self(vec![op_token_base(kind, select1_bits(lane), 1, 0, 0, false), idx])
    }

    pub(super) fn cb_decl(slot: u32, vectors: u32) -> Self {
        Self(vec![op_token_base(REG_CB, 0, 2, 0, 0, false), slot, vectors])
    }

    pub(super) fn cb_swiz(slot: u32, vec_idx: u32, swiz: [u8; 4], rel_temp: Option<(u32, u8)>, m: Mod) -> Self {
        let repr1 = if rel_temp.is_some() { 3 } else { 0 };
        let mut w = vec![op_token_base(REG_CB, swiz_bits(swiz), 2, 0, repr1, !matches!(m, Mod::None))];
        Self::push_mod(&mut w, m);
        w.push(slot);
        w.push(vec_idx);
        if let Some((tr, tl)) = rel_temp {
            w.extend_from_slice(&Self::reg_sel1(REG_TEMP, tr, tl).0);
        }
        Self(w)
    }

    pub(super) fn icb_swiz(base: u32, swiz: [u8; 4], rel_temp: Option<(u32, u8)>) -> Self {
        let repr0 = if rel_temp.is_some() { 3 } else { 0 };
        let mut w = vec![op_token_base(REG_ICB, swiz_bits(swiz), 1, repr0, 0, false), base];
        if let Some((tr, tl)) = rel_temp {
            w.extend_from_slice(&Self::reg_sel1(REG_TEMP, tr, tl).0);
        }
        Self(w)
    }

    pub(super) fn imm1(v: u32) -> Self {
        Self(vec![op_token_base(REG_IMM32, 1, 0, 0, 0, false), v])
    }

    pub(super) fn tmp_dst(r: u32, mask: u8) -> Self {
        Self::reg_mask(REG_TEMP, r, mask)
    }

    pub(super) fn tmp_src(r: u32, swiz: [u8; 4]) -> Self {
        Self::reg_swiz(REG_TEMP, r, swiz, Mod::None)
    }

    pub(super) fn tmp_mod(r: u32, swiz: [u8; 4], m: Mod) -> Self {
        Self::reg_swiz(REG_TEMP, r, swiz, m)
    }

    pub(super) fn tmp_sel1(r: u32, lane: u8) -> Self {
        Self::reg_sel1(REG_TEMP, r, lane)
    }
}

pub(super) struct CodeBuf {
    pub words: Vec<u32>,
    pub last_opcode: u32,
}

impl CodeBuf {
    pub(super) fn new() -> Self {
        Self { words: Vec::new(), last_opcode: u32::MAX }
    }

    pub(super) fn emit(&mut self, opcode: u32, flags: u32, ops: &[Opnd], extra: &[u32]) {
        let len = 1 + ops.iter().map(|o| o.0.len()).sum::<usize>() + extra.len();
        debug_assert!(len < 128, "SM4/5 instruction length overflow");
        self.last_opcode = opcode & 0x7ff;
        self.words.push((opcode & 0x7ff) | (flags & 0xfff800) | ((len as u32) << 24));
        for o in ops {
            self.words.extend_from_slice(&o.0);
        }
        self.words.extend_from_slice(extra);
    }

    pub(super) fn emit_ext_offset(&mut self, opcode: u32, flags: u32, off: [i32; 3], ops: &[Opnd]) {
        let len = 2 + ops.iter().map(|o| o.0.len()).sum::<usize>();
        self.last_opcode = opcode & 0x7ff;
        self.words.push((opcode & 0x7ff) | (flags & 0xfff800) | ((len as u32) << 24) | (1 << 31));
        let ext = 1u32
            | (((off[0] & 0xf) as u32) << 9)
            | (((off[1] & 0xf) as u32) << 13)
            | (((off[2] & 0xf) as u32) << 17);
        self.words.push(ext);
        for o in ops {
            self.words.extend_from_slice(&o.0);
        }
    }

    pub(super) fn emit_icb(&mut self, data: &[[u32; 4]]) {
        if data.is_empty() {
            return;
        }
        let len = 2 + data.len() * 4;
        // opcode 53 = customdata, class 3 = immediate constant buffer
        self.words.push(53 | (3 << 11));
        self.words.push(len as u32);
        for v in data {
            self.words.extend_from_slice(v);
        }
    }
}

pub(super) fn mask_for(n: u8) -> u8 {
    (1u8 << n.min(4)) - 1
}

// ---------------------------------------------------------------------------
// Signatures (`ISG1`/`OSG1`), `RDEF`, `STAT`, DXBC container
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) struct SigRow {
    pub semantic_name: String,
    pub semantic_index: u32,
    pub system_value: u32,
    pub component_type: u32,
    pub register: u32,
    pub mask: u8,
    pub rw_mask: u8,
}

fn push_cstr_padded(buf: &mut Vec<u8>, s: &str) -> u32 {
    let off = buf.len() as u32;
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
    off
}

fn build_sig1(rows: &[SigRow]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());
    let str_base = 8 + rows.len() * 32;
    let mut strs = Vec::new();
    for r in rows {
        let name_off = (str_base + strs.len()) as u32;
        strs.extend_from_slice(r.semantic_name.as_bytes());
        strs.push(0);
        while strs.len() % 4 != 0 {
            strs.push(0);
        }
        buf.extend_from_slice(&0u32.to_le_bytes()); // stream
        buf.extend_from_slice(&name_off.to_le_bytes());
        buf.extend_from_slice(&r.semantic_index.to_le_bytes());
        buf.extend_from_slice(&r.system_value.to_le_bytes());
        buf.extend_from_slice(&r.component_type.to_le_bytes());
        buf.extend_from_slice(&r.register.to_le_bytes());
        buf.push(r.mask);
        buf.push(r.rw_mask);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // min_precision
    }
    buf.extend_from_slice(&strs);
    buf
}

#[derive(Clone, Debug)]
pub(super) struct CbVarMeta {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub ty: Type,
    pub row_major: bool,
    pub used: bool,
}

#[derive(Clone, Debug)]
pub(super) struct CbMeta {
    pub name: String,
    pub slot: u32,
    pub vectors: u32,
    pub vars: Vec<CbVarMeta>,
}

#[derive(Clone, Debug)]
pub(super) struct ResMeta {
    pub name: String,
    pub slot: u32,
    pub kind: ResKind,
    pub used_counter: bool,
    pub has_opc: bool,
    pub stride: u32,
}

fn write_rdef_type(buf: &mut Vec<u8>, ty: &Type, row_major: bool, env: &TypeEnv, sm5: bool) -> u32 {
    let type_stride = if sm5 { 36usize } else { 16usize };
    let (inner, elements) = match ty {
        Type::Array(e, n) => (e.as_ref(), *n as u16),
        other => (other, 0u16),
    };
    let (class, var_type, rows, cols, name_str, members) = match inner {
        Type::Scalar(s) => (0u16, s.rdef_var_type(), 1u16, 1u16, String::new(), vec![]),
        Type::Vec(s, n) => (1u16, s.rdef_var_type(), 1u16, u16::from(*n), String::new(), vec![]),
        Type::Mat(s, r, c) => (
            if row_major { 2u16 } else { 3u16 },
            s.rdef_var_type(),
            u16::from(*r),
            u16::from(*c),
            String::new(),
            vec![],
        ),
        Type::Struct(id) => {
            let st = &env.structs[*id];
            let mut m = Vec::new();
            let mut off = 0u32;
            for f in &st.fields {
                let rm = f.row_major.unwrap_or(row_major);
                off = align_cb(off, &f.ty, env, rm);
                let mt = write_rdef_type(buf, &f.ty, rm, env, sm5);
                let mn = push_cstr_padded(buf, &f.name);
                m.push((mn, mt, off));
                off += f.ty.cb_size(env, rm);
            }
            (5u16, 0u16, 1u16, (off.div_ceil(4)).min(u16::MAX as u32) as u16, st.name.clone(), m)
        }
        _ => (0u16, 0u16, 0u16, 0u16, String::new(), vec![]),
    };
    let mem_off = if members.is_empty() {
        0u32
    } else {
        let o = buf.len() as u32;
        for (mn, mt, mo) in &members {
            buf.extend_from_slice(&mn.to_le_bytes());
            buf.extend_from_slice(&mt.to_le_bytes());
            buf.extend_from_slice(&mo.to_le_bytes());
        }
        o
    };
    let name_off = if sm5 && !name_str.is_empty() {
        push_cstr_padded(buf, &name_str)
    } else {
        0u32
    };
    let off = buf.len() as u32;
    buf.extend_from_slice(&class.to_le_bytes());
    buf.extend_from_slice(&var_type.to_le_bytes());
    buf.extend_from_slice(&rows.to_le_bytes());
    buf.extend_from_slice(&cols.to_le_bytes());
    buf.extend_from_slice(&elements.to_le_bytes());
    buf.extend_from_slice(&(members.len() as u16).to_le_bytes());
    buf.extend_from_slice(&mem_off.to_le_bytes());
    if type_stride == 36 {
        buf.extend_from_slice(&[0u8; 16]);
        buf.extend_from_slice(&name_off.to_le_bytes());
    }
    off
}

fn build_rdef(
    profile: Profile,
    flags1: u32,
    cbs: &[&CbMeta],
    resources: &[&ResMeta],
    env: &TypeEnv,
) -> Vec<u8> {
    let sm5 = profile.major >= 5;
    let hdr_size = if sm5 { 60usize } else { 28usize };
    let var_stride = if sm5 { 40usize } else { 24usize };
    let type_stride = if sm5 { 36usize } else { 16usize };
    let mut buf = vec![0u8; hdr_size];

    let rb_count = cbs.len() + resources.len();
    let rb_off = if rb_count == 0 { 0u32 } else { buf.len() as u32 };
    buf.resize(buf.len() + rb_count * 32, 0);

    let cb_off = if cbs.is_empty() { 0u32 } else { buf.len() as u32 };
    buf.resize(buf.len() + cbs.len() * 24, 0);

    let mut rb_idx = 0usize;
    let mut write_rb = |buf: &mut Vec<u8>, name: &str, it: u32, rt: u32, dim: u32, samples: u32, bp: u32, uflags: u32| {
        let noff = push_cstr_padded(buf, name);
        let o = rb_off as usize + rb_idx * 32;
        buf[o..o + 4].copy_from_slice(&noff.to_le_bytes());
        buf[o + 4..o + 8].copy_from_slice(&it.to_le_bytes());
        buf[o + 8..o + 12].copy_from_slice(&rt.to_le_bytes());
        buf[o + 12..o + 16].copy_from_slice(&dim.to_le_bytes());
        buf[o + 16..o + 20].copy_from_slice(&samples.to_le_bytes());
        buf[o + 20..o + 24].copy_from_slice(&bp.to_le_bytes());
        buf[o + 24..o + 28].copy_from_slice(&1u32.to_le_bytes());
        buf[o + 28..o + 32].copy_from_slice(&uflags.to_le_bytes());
        rb_idx += 1;
    };

    for (ci, cb) in cbs.iter().enumerate() {
        write_rb(&mut buf, &cb.name, 0, 0, 0, 0, cb.slot, 0);
        let var_off = if cb.vars.is_empty() { 0u32 } else { buf.len() as u32 };
        buf.resize(buf.len() + cb.vars.len() * var_stride, 0);
        for (vi, v) in cb.vars.iter().enumerate() {
            let vn = push_cstr_padded(&mut buf, &v.name);
            let vt = write_rdef_type(&mut buf, &v.ty, v.row_major, env, sm5);
            let vo = var_off as usize + vi * var_stride;
            buf[vo..vo + 4].copy_from_slice(&vn.to_le_bytes());
            buf[vo + 4..vo + 8].copy_from_slice(&v.offset.to_le_bytes());
            buf[vo + 8..vo + 12].copy_from_slice(&v.size.to_le_bytes());
            buf[vo + 12..vo + 16].copy_from_slice(&if v.used { 2u32 } else { 0u32 }.to_le_bytes());
            buf[vo + 16..vo + 20].copy_from_slice(&vt.to_le_bytes());
            buf[vo + 20..vo + 24].copy_from_slice(&0u32.to_le_bytes());
            if var_stride == 40 {
                buf[vo + 24..vo + 28].copy_from_slice(&u32::MAX.to_le_bytes());
                buf[vo + 32..vo + 36].copy_from_slice(&u32::MAX.to_le_bytes());
            }
        }
        let cn = push_cstr_padded(&mut buf, &cb.name);
        let co = cb_off as usize + ci * 24;
        buf[co..co + 4].copy_from_slice(&cn.to_le_bytes());
        buf[co + 4..co + 8].copy_from_slice(&(cb.vars.len() as u32).to_le_bytes());
        buf[co + 8..co + 12].copy_from_slice(&var_off.to_le_bytes());
        buf[co + 12..co + 16].copy_from_slice(&(cb.vectors * 16).to_le_bytes());
        buf[co + 16..co + 20].copy_from_slice(&0u32.to_le_bytes());
        buf[co + 20..co + 24].copy_from_slice(&0u32.to_le_bytes());
    }

    for r in resources {
        let (it, rt, dim, samples, uf) = match &r.kind {
            ResKind::Sampler => (3, 0, 0, 0, 0),
            ResKind::SamplerComparison => (3, 0, 0, 0, 2),
            ResKind::Stream { .. } | ResKind::InputPatch { .. } | ResKind::OutputPatch { .. } => continue,
            ResKind::Buffer { elem, comps } => (2, elem.rdef_return_type(), 1, u32::MAX, comp_flags(*comps)),
            ResKind::Texture2D { elem, comps } => (2, elem.rdef_return_type(), 4, u32::MAX, comp_flags(*comps)),
            ResKind::Texture2DArray { elem, comps } => (2, elem.rdef_return_type(), 5, u32::MAX, comp_flags(*comps)),
            ResKind::TextureCube { elem, comps } => (2, elem.rdef_return_type(), 9, u32::MAX, comp_flags(*comps)),
            ResKind::StructuredBuffer { .. } => (5, 7, 1, r.stride, 0),
            ResKind::ByteAddressBuffer => (7, 7, 11, 0, 0),
            ResKind::RwBuffer { elem, comps } => (4, elem.rdef_return_type(), 1, 0, comp_flags(*comps)),
            ResKind::RwTexture2D { elem, comps } => (4, elem.rdef_return_type(), 4, 0, comp_flags(*comps)),
            ResKind::RwTexture2DArray { elem, comps } => (4, elem.rdef_return_type(), 5, 0, comp_flags(*comps)),
            ResKind::RwStructuredBuffer { .. } => (
                if r.used_counter || r.has_opc { 11 } else { 6 },
                7,
                1,
                r.stride,
                0,
            ),
            ResKind::AppendStructuredBuffer { .. } => (9, 7, 1, r.stride, 0),
            ResKind::ConsumeStructuredBuffer { .. } => (10, 7, 1, r.stride, 0),
            ResKind::RwByteAddressBuffer => (8, 7, 11, 0, 0),
        };
        write_rb(&mut buf, &r.name, it, rt, dim, samples, r.slot, uf);
    }

    let creator = push_cstr_padded(&mut buf, "ASPF Native HLSL Compiler");
    let target_raw = (u32::from(profile.stage.rdef_target_hi()) << 16)
        | (u32::from(profile.major) << 8)
        | u32::from(profile.minor);
    buf[0..4].copy_from_slice(&(cbs.len() as u32).to_le_bytes());
    buf[4..8].copy_from_slice(&cb_off.to_le_bytes());
    buf[8..12].copy_from_slice(&(rb_count as u32).to_le_bytes());
    buf[12..16].copy_from_slice(&rb_off.to_le_bytes());
    buf[16..20].copy_from_slice(&target_raw.to_le_bytes());
    buf[20..24].copy_from_slice(&flags1.to_le_bytes());
    buf[24..28].copy_from_slice(&creator.to_le_bytes());
    if sm5 {
        buf[28..32].copy_from_slice(b"RD11");
        buf[32..36].copy_from_slice(&60u32.to_le_bytes());
        buf[36..40].copy_from_slice(&24u32.to_le_bytes());
        buf[40..44].copy_from_slice(&32u32.to_le_bytes());
        buf[44..48].copy_from_slice(&(var_stride as u32).to_le_bytes());
        buf[48..52].copy_from_slice(&(type_stride as u32).to_le_bytes());
        buf[52..56].copy_from_slice(&12u32.to_le_bytes());
        buf[56..60].copy_from_slice(&0u32.to_le_bytes());
    }
    buf
}

fn comp_flags(comps: u8) -> u32 {
    match comps {
        2 => 0x4,
        3 => 0x8,
        4 => 0xC,
        _ => 0,
    }
}

pub(super) fn finalize_dxbc(
    profile: Profile,
    flags1: u32,
    inputs: &[SigRow],
    outputs: &[SigRow],
    patch_constants: &[SigRow],
    rts0: Option<&[u8]>,
    cbs: &[&CbMeta],
    resources: &[&ResMeta],
    env: &TypeEnv,
    header_words: &[u32],
    body_words: &[u32],
) -> Option<Vec<u8>> {
    let version = (profile.stage.program_type() << 16)
        | (u32::from(profile.major) << 4)
        | u32::from(profile.minor);
    let total_words = 2 + header_words.len() + body_words.len();
    let mut prog = Vec::with_capacity(total_words * 4);
    prog.extend_from_slice(&version.to_le_bytes());
    prog.extend_from_slice(&(total_words as u32).to_le_bytes());
    for w in header_words.iter().chain(body_words) {
        prog.extend_from_slice(&w.to_le_bytes());
    }
    let fourcc = if profile.major >= 5 { *b"SHEX" } else { *b"SHDR" };
    let rdef = build_rdef(profile, flags1, cbs, resources, env);
    let isg1 = build_sig1(if profile.stage == Stage::Compute { &[] } else { inputs });
    let osg1 = build_sig1(if profile.stage == Stage::Compute { &[] } else { outputs });
    let psg1 = if matches!(profile.stage, Stage::Hull | Stage::Domain) {
        Some(build_sig1(patch_constants))
    } else {
        None
    };
    let mut parts: Vec<([u8; 4], &[u8])> = vec![
        (*b"RDEF", &rdef),
        (*b"ISG1", &isg1),
        (*b"OSG1", &osg1),
    ];
    if let Some(ref p) = psg1 {
        parts.push((*b"PSG1", p));
    }
    if let Some(r) = rts0 {
        parts.push((*b"RTS0", r));
    }
    parts.push((fourcc, &prog));
    build_dxbc_container([1, 0, 0, 0], &parts)
}
