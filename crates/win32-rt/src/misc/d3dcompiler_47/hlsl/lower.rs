//! AST-to-SM4/5 DXBC lowering for the native pure-Rust HLSL compiler.

use super::ast::*;
use super::encode::{
    self, CbMeta, CbVarMeta, CodeBuf, Mod, Opnd, ResMeta, SigRow, REG_DISPATCH_ID, REG_FLAT_ID,
    REG_GROUP_ID, REG_INPUT, REG_OUTPUT, REG_RESOURCE, REG_SAMPLER, REG_TGSM, REG_THREAD_ID,
    REG_UAV, REG_VPC, SWIZ_XYZW, mask_for,
};
use super::rootsig;
use super::stages::{collect_dyn_indexed_names, contains_array, GsMeta, TessMeta};
use super::types::{
    align_cb, parse_builtin_numeric, split_semantic, ResKind, Scalar, StructFieldInfo, StructInfo,
    Type, TypeEnv,
};
use super::{HlslError, Profile, Span, Stage};
use std::collections::{HashMap, HashSet};

pub(super) mod op {
    pub const ADD: u32 = 0;
    pub const AND: u32 = 1;
    pub const BREAK: u32 = 2;
    pub const BREAKC: u32 = 3;
    pub const CASE: u32 = 6;
    pub const CONTINUE: u32 = 7;
    pub const CUT: u32 = 9;
    pub const DEFAULT: u32 = 10;
    pub const DDX: u32 = 11;
    pub const DDY: u32 = 12;
    pub const DISCARD: u32 = 13;
    pub const DIV: u32 = 14;
    pub const DP2: u32 = 15;
    pub const DP3: u32 = 16;
    pub const DP4: u32 = 17;
    pub const ELSE: u32 = 18;
    pub const EMIT: u32 = 19;
    pub const ENDIF: u32 = 21;
    pub const ENDLOOP: u32 = 22;
    pub const ENDSWITCH: u32 = 23;
    pub const EQ: u32 = 24;
    pub const EXP: u32 = 25;
    pub const FRC: u32 = 26;
    pub const FTOI: u32 = 27;
    pub const FTOU: u32 = 28;
    pub const GE: u32 = 29;
    pub const IADD: u32 = 30;
    pub const IF: u32 = 31;
    pub const IEQ: u32 = 32;
    pub const IGE: u32 = 33;
    pub const ILT: u32 = 34;
    pub const IMAD: u32 = 35;
    pub const IMAX: u32 = 36;
    pub const IMIN: u32 = 37;
    pub const IMUL: u32 = 38;
    pub const INE: u32 = 39;
    pub const INEG: u32 = 40;
    pub const ISHL: u32 = 41;
    pub const ISHR: u32 = 42;
    pub const ITOF: u32 = 43;
    pub const LD: u32 = 45;
    pub const LOG: u32 = 47;
    pub const LOOP: u32 = 48;
    pub const LT: u32 = 49;
    pub const MAD: u32 = 50;
    pub const MIN: u32 = 51;
    pub const MAX: u32 = 52;
    pub const MOV: u32 = 54;
    pub const MOVC: u32 = 55;
    pub const MUL: u32 = 56;
    pub const NE: u32 = 57;
    pub const NOT: u32 = 59;
    pub const OR: u32 = 60;
    pub const RESINFO: u32 = 61;
    pub const RET: u32 = 62;
    pub const ROUND_NE: u32 = 64;
    pub const ROUND_NI: u32 = 65;
    pub const ROUND_PI: u32 = 66;
    pub const ROUND_Z: u32 = 67;
    pub const RSQ: u32 = 68;
    pub const SAMPLE: u32 = 69;
    pub const SAMPLE_C: u32 = 70;
    pub const SAMPLE_C_LZ: u32 = 71;
    pub const SAMPLE_L: u32 = 72;
    pub const SAMPLE_D: u32 = 73;
    pub const SAMPLE_B: u32 = 74;
    pub const SQRT: u32 = 75;
    pub const SWITCH: u32 = 76;
    pub const SINCOS: u32 = 77;
    pub const UDIV: u32 = 78;
    pub const ULT: u32 = 79;
    pub const UGE: u32 = 80;
    pub const UMUL: u32 = 81;
    pub const UMAD: u32 = 82;
    pub const UMAX: u32 = 83;
    pub const UMIN: u32 = 84;
    pub const USHR: u32 = 85;
    pub const UTOF: u32 = 86;
    pub const XOR: u32 = 87;
    pub const DCL_RESOURCE: u32 = 88;
    pub const DCL_CB: u32 = 89;
    pub const DCL_SAMPLER: u32 = 90;
    pub const DCL_GS_OUTPUT_TOPO: u32 = 92;
    pub const DCL_GS_INPUT_PRIM: u32 = 93;
    pub const DCL_MAX_OUT: u32 = 94;
    pub const DCL_INPUT: u32 = 95;
    pub const DCL_INPUT_SGV: u32 = 96;
    pub const DCL_INPUT_SIV: u32 = 97;
    pub const DCL_INPUT_PS: u32 = 98;
    pub const DCL_INPUT_PS_SGV: u32 = 99;
    pub const DCL_INPUT_PS_SIV: u32 = 100;
    pub const DCL_OUTPUT: u32 = 101;
    pub const DCL_OUTPUT_SIV: u32 = 103;
    pub const DCL_TEMPS: u32 = 104;
    pub const DCL_INDEXABLE_TEMP: u32 = 105;
    pub const DCL_GLOBAL_FLAGS: u32 = 106;
    pub const GATHER4: u32 = 109;
    pub const HS_DECLS: u32 = 113;
    pub const HS_CP_PHASE: u32 = 114;
    pub const HS_FORK_PHASE: u32 = 115;
    pub const BUFINFO: u32 = 121;
    pub const DERIV_RTX_COARSE: u32 = 122;
    pub const DERIV_RTX_FINE: u32 = 123;
    pub const DERIV_RTY_COARSE: u32 = 124;
    pub const DERIV_RTY_FINE: u32 = 125;
    pub const GATHER4_C: u32 = 126;
    pub const GATHER4_PO: u32 = 127;
    pub const GATHER4_PO_C: u32 = 128;
    pub const RCP: u32 = 129;
    pub const F32TOF16: u32 = 130;
    pub const F16TOF32: u32 = 131;
    pub const COUNTBITS: u32 = 134;
    pub const FIRSTBIT_HI: u32 = 135;
    pub const FIRSTBIT_LO: u32 = 136;
    pub const FIRSTBIT_SHI: u32 = 137;
    pub const BFREV: u32 = 141;
    pub const DCL_IN_CP_COUNT: u32 = 147;
    pub const DCL_OUT_CP_COUNT: u32 = 148;
    pub const DCL_TESS_DOMAIN: u32 = 149;
    pub const DCL_TESS_PARTITIONING: u32 = 150;
    pub const DCL_TESS_OUT_PRIM: u32 = 151;
    pub const DCL_HS_MAX_TESSFACTOR: u32 = 152;
    pub const DCL_THREAD_GROUP: u32 = 155;
    pub const DCL_UAV_TYPED: u32 = 156;
    pub const DCL_UAV_RAW: u32 = 157;
    pub const DCL_UAV_STRUCTURED: u32 = 158;
    pub const DCL_TGSM_RAW: u32 = 159;
    pub const DCL_RESOURCE_RAW: u32 = 161;
    pub const DCL_RESOURCE_STRUCTURED: u32 = 162;
    pub const LD_UAV_TYPED: u32 = 163;
    pub const STORE_UAV_TYPED: u32 = 164;
    pub const LD_RAW: u32 = 165;
    pub const STORE_RAW: u32 = 166;
    pub const LD_STRUCTURED: u32 = 167;
    pub const STORE_STRUCTURED: u32 = 168;
    pub const ATOMIC_AND: u32 = 169;
    pub const ATOMIC_OR: u32 = 170;
    pub const ATOMIC_XOR: u32 = 171;
    pub const ATOMIC_CMP_STORE: u32 = 172;
    pub const ATOMIC_IADD: u32 = 173;
    pub const ATOMIC_IMAX: u32 = 174;
    pub const ATOMIC_IMIN: u32 = 175;
    pub const ATOMIC_UMAX: u32 = 176;
    pub const ATOMIC_UMIN: u32 = 177;
    pub const IMM_ATOMIC_ALLOC: u32 = 178;
    pub const IMM_ATOMIC_CONSUME: u32 = 179;
    pub const IMM_ATOMIC_IADD: u32 = 180;
    pub const IMM_ATOMIC_AND: u32 = 181;
    pub const IMM_ATOMIC_OR: u32 = 182;
    pub const IMM_ATOMIC_XOR: u32 = 183;
    pub const IMM_ATOMIC_EXCH: u32 = 184;
    pub const IMM_ATOMIC_CMP_EXCH: u32 = 185;
    pub const IMM_ATOMIC_IMAX: u32 = 186;
    pub const IMM_ATOMIC_IMIN: u32 = 187;
    pub const IMM_ATOMIC_UMAX: u32 = 188;
    pub const IMM_ATOMIC_UMIN: u32 = 189;
    pub const SYNC: u32 = 190;
    pub const DCL_GS_INSTANCES: u32 = 206;

    pub const SAT: u32 = 1 << 13;
    pub const TEST_NZ: u32 = 1 << 18;
    pub const OPC_COUNTER: u32 = 0x0080_0000;
}

pub(super) fn swiz_splat(lane: u8) -> [u8; 4] {
    [lane, lane, lane, lane]
}

pub(super) fn swiz_from_slice(s: &[u8]) -> [u8; 4] {
    let mut out = [0u8; 4];
    for (i, &v) in s.iter().take(4).enumerate() {
        out[i] = v;
    }
    out
}

#[derive(Clone, Debug)]
pub(super) struct Val {
    pub reg: u32,
    pub ty: Type,
}

impl Val {
    pub(super) fn new(reg: u32, ty: Type) -> Self {
        Self { reg, ty }
    }
    pub(super) fn void() -> Self {
        Self { reg: 0, ty: Type::Void }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Place {
    Temp { reg: u32, ty: Type, swiz: Option<Vec<u8>> },
    IdxTemp { slot: u32, base: u32, rel: Option<u32>, ty: Type, swiz: Option<Vec<u8>> },
    Cb { cb_idx: usize, var_idx: usize, vec_base: u32, lane_off: u8, rel: Option<u32>, ty: Type, row_major: bool, swiz: Option<Vec<u8>> },
    Icb { base: u32, rel: Option<u32>, ty: Type, swiz: Option<Vec<u8>> },
    Buf { res_idx: usize, elem_reg: u32, byte_off: u32, ty: Type, swiz: Option<Vec<u8>> },
    Typed { res_idx: usize, coord_reg: u32, ty: Type, swiz: Option<Vec<u8>> },
    Shared { tgsm: u32, byte_off_const: u32, byte_off_reg: Option<u32>, ty: Type, swiz: Option<Vec<u8>> },
    Resource(usize),
}

impl Place {
    fn ty(&self, resources: &[ResInfo]) -> Type {
        match self {
            Self::Temp { ty, .. }
            | Self::IdxTemp { ty, .. }
            | Self::Cb { ty, .. }
            | Self::Icb { ty, .. }
            | Self::Buf { ty, .. }
            | Self::Typed { ty, .. }
            | Self::Shared { ty, .. } => ty.clone(),
            Self::Resource(i) => Type::Resource(resources[*i].kind.clone()),
        }
    }
}

#[derive(Clone)]
struct CbInfo {
    name: String,
    slot: u32,
    vectors: u32,
    dynamic: bool,
    used: bool,
    vars: Vec<CbVarMeta>,
}

pub(super) struct ResInfo {
    pub name: String,
    pub slot: u32,
    pub kind: ResKind,
    pub stride: u32,
    pub used: bool,
    pub used_counter: bool,
    pub has_opc: bool,
}

struct SharedInfo {
    id: u32,
    bytes: u32,
    ty: Type,
}

#[derive(Clone)]
pub(super) enum ConstVal {
    Scalar(Scalar, u32),
    Icb { base: u32, ty: Type },
}

#[derive(Clone)]
pub(super) enum Symbol {
    Local { reg: u32, ty: Type },
    IdxLocal { slot: u32, ty: Type },
    Stream { elem: Type },
    CbVar { cb_idx: usize, var_idx: usize },
    Resource(usize),
    Shared(usize),
    Const(ConstVal),
}

pub(super) struct InputDecl {
    pub(super) reg_kind: u32,
    pub(super) reg_idx: u32,
    pub(super) dim0: Option<u32>,
    pub(super) mask: u8,
    pub(super) dcl_op: u32,
    pub(super) dcl_flags: u32,
    pub(super) sysval: Option<u32>,
    pub(super) scalar_sys: Option<u32>,
    pub(super) dst_temp: u32,
}

pub(super) struct OutputDecl {
    pub(super) reg_idx: u32, // u32::MAX for SV_Depth
    pub(super) mask: u8,
    pub(super) dcl_op: u32,
    pub(super) sysval: Option<u32>,
}

enum CtrlKind {
    Loop { step: Option<Expr>, do_cond: Option<Expr> },
    Switch,
    CallLoop,
}

struct CallFrame {
    ret_ty: Type,
    ret_reg: u32,
    wrapped: bool,
    ret_flag: Option<u32>,
    loop_depth_at_entry: usize,
}

pub(super) struct Lowerer<'a> {
    pub(super) profile: Profile,
    default_row_major: bool,
    pub(super) env: TypeEnv,
    cbs: Vec<CbInfo>,
    pub(super) resources: Vec<ResInfo>,
    shared: Vec<SharedInfo>,
    shared_bytes: u32,
    pub(super) funcs: Vec<&'a FuncDef>,
    icb_data: Vec<[u32; 4]>,
    pub(super) scopes: Vec<HashMap<String, Symbol>>,
    pub(super) const_scalars: HashMap<String, (Scalar, u32)>,
    pub(super) code: CodeBuf,
    pub(super) next_temp: u32,
    pub(super) xtemps: Vec<(u32, u32)>,
    pub(super) dyn_locals: HashSet<String>,
    pub(super) sig_inputs: Vec<SigRow>,
    pub(super) sig_outputs: Vec<SigRow>,
    pub(super) sig_patch_constants: Vec<SigRow>,
    pub(super) in_decls: Vec<InputDecl>,
    pub(super) out_decls: Vec<OutputDecl>,
    used_cs_sys: HashSet<u32>,
    pub(super) next_in_reg: u32,
    next_out_reg: u32,
    pub(super) next_pc_reg: u32,
    early_depth: bool,
    thread_group: Option<[u32; 3]>,
    pub(super) gs: Option<GsMeta>,
    pub(super) tess: Option<TessMeta>,
    embedded_rts0: Option<Vec<u8>>,
    pub(super) entry_out_params: Vec<(u32, Type, Vec<Binding>, Span)>,
    ctrl_stack: Vec<CtrlKind>,
    call_stack: Vec<usize>,
    call_frames: Vec<CallFrame>,
    last_stmt_exited: bool,
}

pub(super) fn compile_module(
    module: &Module,
    entrypoint: &str,
    profile: Profile,
    flags1: u32,
    default_row_major: bool,
) -> Result<Vec<u8>, HlslError> {
    let mut l = Lowerer {
        profile,
        default_row_major,
        env: TypeEnv::default(),
        cbs: Vec::new(),
        resources: Vec::new(),
        shared: Vec::new(),
        shared_bytes: 0,
        funcs: Vec::new(),
        icb_data: Vec::new(),
        scopes: vec![HashMap::new()],
        const_scalars: HashMap::new(),
        code: CodeBuf::new(),
        next_temp: 0,
        xtemps: Vec::new(),
        dyn_locals: HashSet::new(),
        sig_inputs: Vec::new(),
        sig_outputs: Vec::new(),
        sig_patch_constants: Vec::new(),
        in_decls: Vec::new(),
        out_decls: Vec::new(),
        used_cs_sys: HashSet::new(),
        next_in_reg: 0,
        next_out_reg: 0,
        next_pc_reg: 0,
        early_depth: false,
        thread_group: None,
        gs: None,
        tess: None,
        embedded_rts0: None,
        entry_out_params: Vec::new(),
        ctrl_stack: Vec::new(),
        call_stack: Vec::new(),
        call_frames: Vec::new(),
        last_stmt_exited: false,
    };
    l.collect_module(module)?;
    l.lower_entry(entrypoint)?;
    l.finish(flags1)
}

impl<'a> Lowerer<'a> {
    pub(super) fn alloc_temp(&mut self) -> u32 {
        let r = self.next_temp;
        self.next_temp += 1;
        r
    }

    pub(super) fn alloc_temps(&mut self, count: u32) -> u32 {
        let r = self.next_temp;
        self.next_temp += count;
        r
    }

    pub(super) fn imm_u32(&mut self, v: u32) -> u32 {
        let r = self.alloc_temp();
        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(r, 15), Opnd::imm1(v)], &[]);
        r
    }

    pub(super) fn imm_f32(&mut self, v: f32) -> u32 {
        self.imm_u32(v.to_bits())
    }

    pub(super) fn alloc_xtemp(&mut self, count: u32, span: &Span) -> Result<u32, HlslError> {
        let count = count.max(1);
        let used: u32 = self.xtemps.iter().map(|&(c, _)| c).sum();
        if count > 4096 - used || self.xtemps.len() >= 4096 {
            return Err(HlslError::diag(span, "indexable temporary array exceeds 4096 vectors"));
        }
        let slot = self.xtemps.len() as u32;
        self.xtemps.push((count, 4));
        Ok(slot)
    }

    pub(super) fn zero_temps(&mut self, base: u32, count: u32) {
        for i in 0..count {
            self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(base + i, 15), Opnd::imm1(0)], &[]);
        }
    }

    fn copy_temps(&mut self, dst: u32, src: u32, count: u32) {
        for i in 0..count {
            self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst + i, 15), Opnd::tmp_src(src + i, SWIZ_XYZW)], &[]);
        }
    }

    fn lookup(&self, name: &str) -> Option<&Symbol> {
        for s in self.scopes.iter().rev() {
            if let Some(sym) = s.get(name) {
                return Some(sym);
            }
        }
        None
    }

    pub(super) fn insert_local(&mut self, name: String, sym: Symbol) {
        self.scopes.last_mut().unwrap().insert(name, sym);
    }

    pub(super) fn resolve_with_dims(&self, spec: &TypeSpec, dims: &[Option<Expr>]) -> Result<Type, HlslError> {
        let mut ty = self.env.resolve(spec)?;
        for d in dims.iter().rev() {
            let Some(expr) = d else {
                return Err(HlslError::diag(&spec.span, "unsized array dimension requires an initializer"));
            };
            let n = self.eval_const_i64(expr)?;
            if !(1..=4096).contains(&n) {
                return Err(HlslError::diag(&expr.span, format!("invalid array dimension {n}")));
            }
            ty = Type::Array(Box::new(ty), n as u32);
        }
        Ok(ty)
    }

    fn find_register(bindings: &[Binding], want: char) -> Result<Option<u32>, HlslError> {
        for b in bindings {
            if let BindingKind::Register { prefix, index, space } = b.kind {
                if space != 0 {
                    return Err(HlslError::unsupported(&b.span, format!("register space{space} (SM 5.1+)")));
                }
                if prefix == want || (want == 'b' && prefix == 'c') {
                    return Ok(Some(index));
                }
                return Err(HlslError::diag(&b.span, format!("unexpected register prefix '{prefix}' (expected '{want}')")));
            }
        }
        Ok(None)
    }

    fn find_packoffset(bindings: &[Binding]) -> Option<(u32, u8)> {
        bindings.iter().find_map(|b| match b.kind {
            BindingKind::PackOffset { reg, comp } => Some((reg, comp)),
            _ => None,
        })
    }

    pub(super) fn find_semantic(bindings: &[Binding]) -> Option<(String, &Span)> {
        bindings.iter().find_map(|b| match &b.kind {
            BindingKind::Semantic(s) => Some((s.clone(), &b.span)),
            _ => None,
        })
    }

    fn next_free_cb_slot(&self) -> u32 {
        let used: HashSet<u32> = self.cbs.iter().map(|c| c.slot).collect();
        (0..14).find(|s| !used.contains(s)).unwrap_or(14)
    }

    fn next_free_res_slot(&self, prefix: char) -> u32 {
        let used: HashSet<u32> = self.resources.iter().filter(|r| r.kind.reg_prefix() == prefix).map(|r| r.slot).collect();
        (0..128).find(|s| !used.contains(s)).unwrap_or(128)
    }

    fn collect_module(&mut self, module: &'a Module) -> Result<(), HlslError> {
        // Reserve explicitly bound slots? We assign explicit first during pass, auto-slots cleanly avoid collisions.
        let mut pending_globals: Vec<&VarDecl> = Vec::new();
        let mut pending_cb_auto: Vec<usize> = Vec::new();
        let mut pending_res_auto: Vec<usize> = Vec::new();

        for item in &module.items {
            match item {
                Item::Typedef { name, ty, dims } => {
                    let resolved = self.resolve_with_dims(ty, dims)?;
                    self.env.typedefs.insert(name.clone(), resolved);
                }
                Item::Struct(sd) => {
                    if self.env.struct_ids.contains_key(&sd.name) {
                        return Err(HlslError::diag(&sd.span, format!("redefinition of struct '{}'", sd.name)));
                    }
                    let mut fields = Vec::new();
                    let mut reg_offset = 0u32;
                    for f in &sd.fields {
                        let fty = self.resolve_with_dims(&f.ty, &f.dims)?;
                        let slots = fty.reg_slots(&self.env);
                        if matches!(fty, Type::Resource(_)) {
                            return Err(HlslError::unsupported(&f.span, "resource inside struct"));
                        }
                        fields.push(StructFieldInfo {
                            name: f.name.clone(),
                            ty: fty,
                            semantic: Self::find_semantic(&f.bindings).map(|(s, _)| s),
                            interp: f.ty.quals.interp,
                            row_major: f.ty.quals.row_major,
                            reg_offset,
                        });
                        reg_offset += slots;
                    }
                    let id = self.env.structs.len();
                    self.env.structs.push(StructInfo { name: sd.name.clone(), fields });
                    self.env.struct_ids.insert(sd.name.clone(), id);
                }
                Item::CBuffer(cb) => {
                    let explicit = Self::find_register(&cb.bindings, 'b')?;
                    let cb_idx = self.cbs.len();
                    let mut vars = Vec::new();
                    let mut off = 0u32;
                    let mut max_end = 0u32;
                    for f in &cb.fields {
                        let fty = self.resolve_with_dims(&f.ty, &f.dims)?;
                        let rm = f.ty.quals.row_major.unwrap_or(self.default_row_major);
                        if let Some((reg, comp)) = Self::find_packoffset(&f.bindings) {
                            off = reg * 16 + u32::from(comp) * 4;
                        } else {
                            off = align_cb(off, &fty, &self.env, rm);
                        }
                        let sz = fty.cb_size(&self.env, rm);
                        let var_idx = vars.len();
                        vars.push(CbVarMeta { name: f.name.clone(), offset: off, size: sz, ty: fty, row_major: rm, used: false });
                        self.insert_local(f.name.clone(), Symbol::CbVar { cb_idx, var_idx });
                        off += sz;
                        max_end = max_end.max(off);
                    }
                    let vectors = max_end.div_ceil(16).max(1);
                    if vectors > 4096 {
                        return Err(HlslError::diag(&cb.span, format!("cbuffer '{}' exceeds 4096 vectors", cb.name)));
                    }
                    let slot = explicit.unwrap_or(u32::MAX);
                    self.cbs.push(CbInfo { name: cb.name.clone(), slot, vectors, dynamic: false, used: false, vars });
                    if explicit.is_none() {
                        pending_cb_auto.push(cb_idx);
                    }
                }
                Item::Global(v) => {
                    if v.ty.quals.is_groupshared {
                        if self.profile.stage != Stage::Compute {
                            return Err(HlslError::diag(&v.span, "groupshared requires a compute shader"));
                        }
                        let ty = self.resolve_with_dims(&v.ty, &v.dims)?;
                        let bytes = ty.tight_bytes(&self.env);
                        if bytes == 0 || self.shared_bytes + bytes > 32768 {
                            return Err(HlslError::diag(&v.span, "groupshared storage exceeds 32768 bytes"));
                        }
                        let id = self.shared.len() as u32;
                        let idx = self.shared.len();
                        self.shared.push(SharedInfo { id, bytes, ty });
                        self.shared_bytes += bytes;
                        self.insert_local(v.name.clone(), Symbol::Shared(idx));
                    } else if v.ty.quals.is_static {
                        let (ty, init) = self.resolve_static_global(v)?;
                        self.register_const(&v.name, ty, init, &v.span)?;
                    } else {
                        let base = self.env.resolve(&v.ty)?;
                        if let Type::Resource(kind) = base {
                            if !v.dims.is_empty() {
                                return Err(HlslError::unsupported(&v.span, "resource array"));
                            }
                            let prefix = kind.reg_prefix();
                            if prefix == '\0' {
                                return Err(HlslError::diag(&v.span, "stream or patch type must be a function parameter"));
                            }
                            let explicit = Self::find_register(&v.bindings, prefix)?;
                            let stride = match &kind {
                                ResKind::StructuredBuffer { elem }
                                | ResKind::RwStructuredBuffer { elem }
                                | ResKind::AppendStructuredBuffer { elem }
                                | ResKind::ConsumeStructuredBuffer { elem } => elem.tight_bytes(&self.env),
                                _ => 0,
                            };
                            let idx = self.resources.len();
                            self.resources.push(ResInfo {
                                name: v.name.clone(),
                                slot: explicit.unwrap_or(u32::MAX),
                                kind,
                                stride,
                                used: false,
                                used_counter: false,
                                has_opc: false,
                            });
                            if explicit.is_none() {
                                pending_res_auto.push(idx);
                            }
                            self.insert_local(v.name.clone(), Symbol::Resource(idx));
                        } else if v.ty.quals.is_const && v.init.is_some() && !v.ty.quals.is_uniform {
                            let (ty, init) = self.resolve_static_global(v)?;
                            self.register_const(&v.name, ty, init, &v.span)?;
                        } else {
                            pending_globals.push(v);
                        }
                    }
                }
                Item::Function(f) => {
                    if f.body.is_some() {
                        self.funcs.push(f);
                    }
                }
            }
        }

        if !pending_globals.is_empty() {
            let cb_idx = self.cbs.len();
            let mut vars = Vec::new();
            let mut off = 0u32;
            let mut max_end = 0u32;
            for v in pending_globals {
                let ty = self.resolve_with_dims(&v.ty, &v.dims)?;
                let rm = v.ty.quals.row_major.unwrap_or(self.default_row_major);
                if let Some((reg, comp)) = Self::find_packoffset(&v.bindings) {
                    off = reg * 16 + u32::from(comp) * 4;
                } else {
                    off = align_cb(off, &ty, &self.env, rm);
                }
                let sz = ty.cb_size(&self.env, rm);
                let var_idx = vars.len();
                vars.push(CbVarMeta { name: v.name.clone(), offset: off, size: sz, ty, row_major: rm, used: false });
                self.insert_local(v.name.clone(), Symbol::CbVar { cb_idx, var_idx });
                off += sz;
                max_end = max_end.max(off);
            }
            let vectors = max_end.div_ceil(16).max(1);
            self.cbs.push(CbInfo { name: "$Globals".to_owned(), slot: u32::MAX, vectors, dynamic: false, used: false, vars });
            pending_cb_auto.push(cb_idx);
        }

        for idx in pending_cb_auto {
            self.cbs[idx].slot = self.next_free_cb_slot();
        }
        for idx in pending_res_auto {
            let p = self.resources[idx].kind.reg_prefix();
            self.resources[idx].slot = self.next_free_res_slot(p);
        }
        Ok(())
    }

    fn resolve_static_global(&self, v: &VarDecl) -> Result<(Type, Option<Expr>), HlslError> {
        let mut base = self.env.resolve(&v.ty)?;
        if v.dims.len() == 1 && v.dims[0].is_none() {
            if let Some(Expr { kind: ExprKind::InitList(elems), .. }) = &v.init {
                if elems.is_empty() {
                    return Err(HlslError::diag(&v.span, "empty unsized array initializer"));
                }
                return Ok((Type::Array(Box::new(base), elems.len() as u32), v.init.clone()));
            }
        }
        for d in v.dims.iter().rev() {
            let Some(e) = d else {
                return Err(HlslError::diag(&v.span, "unsized array requires initializer list"));
            };
            let n = self.eval_const_i64(e)?;
            if !(1..=4096).contains(&n) {
                return Err(HlslError::diag(&e.span, "invalid array size"));
            }
            base = Type::Array(Box::new(base), n as u32);
        }
        Ok((base, v.init.clone()))
    }

    fn register_const(&mut self, name: &str, ty: Type, init: Option<Expr>, span: &Span) -> Result<(), HlslError> {
        if let Type::Scalar(s) = ty {
            let bits = if let Some(ref e) = init {
                self.eval_const_scalar(e, s)?
            } else {
                0
            };
            self.const_scalars.insert(name.to_owned(), (s, bits));
            self.insert_local(name.to_owned(), Symbol::Const(ConstVal::Scalar(s, bits)));
            return Ok(());
        }
        let rows_needed = ty.reg_slots(&self.env) as usize;
        let mut rows = vec![[0u32; 4]; rows_needed];
        if let Some(ref e) = init {
            let mut flat = Vec::new();
            self.eval_const_flat(e, &mut flat)?;
            self.pack_const_into(&ty, &flat, &mut 0, &mut rows, 0, span)?;
        }
        let base = self.icb_data.len() as u32;
        self.icb_data.extend(rows);
        self.insert_local(name.to_owned(), Symbol::Const(ConstVal::Icb { base, ty }));
        Ok(())
    }

    fn eval_const_flat(&self, e: &Expr, out: &mut Vec<(Scalar, u32)>) -> Result<(), HlslError> {
        match &e.kind {
            ExprKind::InitList(items) => {
                for it in items {
                    self.eval_const_flat(it, out)?;
                }
                Ok(())
            }
            ExprKind::Call { callee, args } if parse_builtin_numeric(callee).is_some() => {
                let target = parse_builtin_numeric(callee).unwrap();
                let ts = target.scalar().unwrap();
                let want = target.scalar_count(&self.env) as usize;
                let mut tmp = Vec::new();
                for a in args {
                    self.eval_const_flat(a, &mut tmp)?;
                }
                if tmp.len() == 1 && want > 1 {
                    let b = cast_const_bits(tmp[0].0, tmp[0].1, ts);
                    for _ in 0..want {
                        out.push((ts, b));
                    }
                } else if tmp.len() == want {
                    for (s, b) in tmp {
                        out.push((ts, cast_const_bits(s, b, ts)));
                    }
                } else {
                    return Err(HlslError::diag(&e.span, "constant constructor lane count mismatch"));
                }
                Ok(())
            }
            _ => {
                let (s, b) = self.eval_const_any(e)?;
                out.push((s, b));
                Ok(())
            }
        }
    }

    fn pack_const_into(
        &self,
        ty: &Type,
        flat: &[(Scalar, u32)],
        pos: &mut usize,
        rows: &mut [[u32; 4]],
        base_row: usize,
        span: &Span,
    ) -> Result<(), HlslError> {
        match ty {
            Type::Scalar(s) => {
                let (fs, fb) = *flat.get(*pos).ok_or_else(|| HlslError::diag(span, "too few constant initializer values"))?;
                *pos += 1;
                rows[base_row][0] = cast_const_bits(fs, fb, *s);
            }
            Type::Vec(s, n) => {
                for i in 0..usize::from(*n) {
                    let (fs, fb) = *flat.get(*pos).ok_or_else(|| HlslError::diag(span, "too few constant initializer values"))?;
                    *pos += 1;
                    rows[base_row][i] = cast_const_bits(fs, fb, *s);
                }
            }
            Type::Mat(s, r, c) => {
                for ri in 0..usize::from(*r) {
                    for ci in 0..usize::from(*c) {
                        let (fs, fb) = *flat.get(*pos).ok_or_else(|| HlslError::diag(span, "too few constant initializer values"))?;
                        *pos += 1;
                        rows[base_row + ri][ci] = cast_const_bits(fs, fb, *s);
                    }
                }
            }
            Type::Array(e, n) => {
                let er = e.reg_slots(&self.env) as usize;
                for i in 0..(*n as usize) {
                    self.pack_const_into(e, flat, pos, rows, base_row + i * er, span)?;
                }
            }
            Type::Struct(id) => {
                for f in &self.env.structs[*id].fields {
                    self.pack_const_into(&f.ty, flat, pos, rows, base_row + f.reg_offset as usize, span)?;
                }
            }
            _ => return Err(HlslError::unsupported(span, "constant initializer for this type")),
        }
        Ok(())
    }

    fn eval_const_any(&self, e: &Expr) -> Result<(Scalar, u32), HlslError> {
        match &e.kind {
            ExprKind::Int(v) => Ok((Scalar::Int, (*v as i32) as u32)),
            ExprKind::Uint(v) => Ok((Scalar::Uint, *v as u32)),
            ExprKind::Float(v) => Ok((Scalar::Float, (*v as f32).to_bits())),
            ExprKind::Bool(v) => Ok((Scalar::Bool, if *v { u32::MAX } else { 0 })),
            ExprKind::Ident(n) => self.const_scalars.get(n).copied().ok_or_else(|| HlslError::diag(&e.span, format!("'{n}' is not a constant expression"))),
            ExprKind::Cast(spec, sub) => {
                let t = self.env.resolve(spec)?;
                let Type::Scalar(s) = t else { return Err(HlslError::diag(&e.span, "expected scalar constant cast")); };
                let (ss, sb) = self.eval_const_any(sub)?;
                Ok((s, cast_const_bits(ss, sb, s)))
            }
            ExprKind::Unary(uop, sub) => {
                let (s, b) = self.eval_const_any(sub)?;
                match uop {
                    UnOp::Plus => Ok((s, b)),
                    UnOp::Neg => Ok(if s == Scalar::Float { (Scalar::Float, (-f32::from_bits(b)).to_bits()) } else { (s, 0u32.wrapping_sub(b)) }),
                    UnOp::Not => Ok((Scalar::Bool, if cast_const_bits(s, b, Scalar::Bool) == 0 { u32::MAX } else { 0 })),
                    UnOp::BitNot if s.is_int() => Ok((s, !b)),
                    _ => Err(HlslError::diag(&e.span, "not a constant expression")),
                }
            }
            ExprKind::Binary(bop, lhs, rhs) => {
                let (sa, ba) = self.eval_const_any(lhs)?;
                let (sb, bb) = self.eval_const_any(rhs)?;
                let s = TypeEnv::promote_scalar(sa, sb);
                let a = cast_const_bits(sa, ba, s);
                let b = cast_const_bits(sb, bb, s);
                if s == Scalar::Float {
                    let (fa, fb) = (f32::from_bits(a), f32::from_bits(b));
                    let res = match bop {
                        BinOp::Add => (Scalar::Float, (fa + fb).to_bits()),
                        BinOp::Sub => (Scalar::Float, (fa - fb).to_bits()),
                        BinOp::Mul => (Scalar::Float, (fa * fb).to_bits()),
                        BinOp::Div => (Scalar::Float, (fa / fb).to_bits()),
                        BinOp::Eq => (Scalar::Bool, if fa == fb { u32::MAX } else { 0 }),
                        BinOp::Ne => (Scalar::Bool, if fa != fb { u32::MAX } else { 0 }),
                        BinOp::Lt => (Scalar::Bool, if fa < fb { u32::MAX } else { 0 }),
                        BinOp::Le => (Scalar::Bool, if fa <= fb { u32::MAX } else { 0 }),
                        BinOp::Gt => (Scalar::Bool, if fa > fb { u32::MAX } else { 0 }),
                        BinOp::Ge => (Scalar::Bool, if fa >= fb { u32::MAX } else { 0 }),
                        _ => return Err(HlslError::diag(&e.span, "invalid float constant operator")),
                    };
                    return Ok(res);
                }
                let res = match bop {
                    BinOp::Add => (s, a.wrapping_add(b)),
                    BinOp::Sub => (s, a.wrapping_sub(b)),
                    BinOp::Mul => (s, a.wrapping_mul(b)),
                    BinOp::Div if b != 0 => (s, if s == Scalar::Int { ((a as i32).wrapping_div(b as i32)) as u32 } else { a / b }),
                    BinOp::Rem if b != 0 => (s, if s == Scalar::Int { ((a as i32).wrapping_rem(b as i32)) as u32 } else { a % b }),
                    BinOp::BitAnd => (s, a & b),
                    BinOp::BitOr => (s, a | b),
                    BinOp::BitXor => (s, a ^ b),
                    BinOp::Shl => (s, a.wrapping_shl(b)),
                    BinOp::Shr => (s, if s == Scalar::Int { ((a as i32).wrapping_shr(b)) as u32 } else { a.wrapping_shr(b) }),
                    BinOp::LogAnd => (Scalar::Bool, if a != 0 && b != 0 { u32::MAX } else { 0 }),
                    BinOp::LogOr => (Scalar::Bool, if a != 0 || b != 0 { u32::MAX } else { 0 }),
                    BinOp::Eq => (Scalar::Bool, if a == b { u32::MAX } else { 0 }),
                    BinOp::Ne => (Scalar::Bool, if a != b { u32::MAX } else { 0 }),
                    BinOp::Lt => (Scalar::Bool, bool_bits(if s == Scalar::Int { (a as i32) < (b as i32) } else { a < b })),
                    BinOp::Le => (Scalar::Bool, bool_bits(if s == Scalar::Int { (a as i32) <= (b as i32) } else { a <= b })),
                    BinOp::Gt => (Scalar::Bool, bool_bits(if s == Scalar::Int { (a as i32) > (b as i32) } else { a > b })),
                    BinOp::Ge => (Scalar::Bool, bool_bits(if s == Scalar::Int { (a as i32) >= (b as i32) } else { a >= b })),
                    _ => return Err(HlslError::diag(&e.span, "invalid constant expression")),
                };
                Ok(res)
            }
            ExprKind::Ternary(c, t, f) => {
                let (sc, bc) = self.eval_const_any(c)?;
                if cast_const_bits(sc, bc, Scalar::Bool) != 0 { self.eval_const_any(t) } else { self.eval_const_any(f) }
            }
            _ => Err(HlslError::diag(&e.span, "expected constant expression")),
        }
    }

    pub(super) fn eval_const_scalar(&self, e: &Expr, target: Scalar) -> Result<u32, HlslError> {
        let (s, b) = self.eval_const_any(e)?;
        Ok(cast_const_bits(s, b, target))
    }

    pub(super) fn eval_const_i64(&self, e: &Expr) -> Result<i64, HlslError> {
        let (s, b) = self.eval_const_any(e)?;
        Ok(match s {
            Scalar::Int => i64::from(b as i32),
            Scalar::Uint => i64::from(b),
            Scalar::Bool => i64::from(b != 0),
            Scalar::Float => f32::from_bits(b) as i64,
        })
    }

    pub(super) fn eval_const_int2(&self, e: &Expr) -> Result<[i32; 2], HlslError> {
        let mut flat = Vec::new();
        self.eval_const_flat(e, &mut flat)?;
        if flat.len() != 2 {
            return Err(HlslError::diag(&e.span, "texel offset must be a constant int2"));
        }
        let x = cast_const_bits(flat[0].0, flat[0].1, Scalar::Int) as i32;
        let y = cast_const_bits(flat[1].0, flat[1].1, Scalar::Int) as i32;
        if !(-8..=7).contains(&x) || !(-8..=7).contains(&y) {
            return Err(HlslError::diag(&e.span, "texel offset must be in [-8, 7]"));
        }
        Ok([x, y])
    }

    // -----------------------------------------------------------------------
    // Entry point & signatures
    // -----------------------------------------------------------------------

    pub(super) fn parse_embedded_rootsig(&mut self, a: &Attr) -> Result<(), HlslError> {
        if a.args.len() != 1 {
            return Err(HlslError::diag(&a.span, "[RootSignature] expects 1 string literal"));
        }
        let ExprKind::Str(ref text) = a.args[0].kind else {
            return Err(HlslError::diag(&a.span, "[RootSignature] expects a string literal"));
        };
        let desc = rootsig::parse_root_signature(
            text,
            dxil_metal::root_signature::RootSignatureVersion::V1_1,
            &a.span,
        )?;
        self.embedded_rts0 = Some(desc.to_rts0());
        Ok(())
    }

    pub(super) fn run_entry_body(
        &mut self,
        body: &[Stmt],
        ret_ty: Type,
        ret_reg: u32,
        entry_outputs: &[(u32, Type, Option<String>, Span)],
        span: &Span,
    ) -> Result<(), HlslError> {
        let mut stmts_exited = false;
        self.call_frames.push(CallFrame {
            ret_ty: ret_ty.clone(),
            ret_reg,
            wrapped: false,
            ret_flag: None,
            loop_depth_at_entry: 0,
        });
        for s in body {
            self.lower_stmt(s)?;
            stmts_exited = self.last_stmt_exited;
        }
        self.call_frames.pop();
        if !stmts_exited {
            if ret_ty != Type::Void && !matches_last_ret(body) {
                return Err(HlslError::diag(span, "not all control paths return a value"));
            }
            self.emit_entry_epilogue(entry_outputs)?;
        } else if self.code.last_opcode != op::RET {
            self.code.emit(op::RET, 0, &[], &[]);
        }
        Ok(())
    }

    fn lower_entry(&mut self, entrypoint: &str) -> Result<(), HlslError> {
        let Some(f_idx) = self.funcs.iter().position(|f| f.name == entrypoint) else {
            return Err(HlslError::Diagnostic(format!("error: entrypoint '{entrypoint}' not found")));
        };
        let func = self.funcs[f_idx];
        match self.profile.stage {
            Stage::Geometry => return self.lower_geometry_entry(func),
            Stage::Hull => return self.lower_hull_entry(func),
            Stage::Domain => return self.lower_domain_entry(func),
            Stage::Vertex | Stage::Pixel | Stage::Compute => {}
        }
        for a in &func.attrs {
            if a.name.eq_ignore_ascii_case("numthreads") {
                if a.args.len() != 3 {
                    return Err(HlslError::diag(&a.span, "numthreads expects 3 integer arguments"));
                }
                let x = self.eval_const_i64(&a.args[0])? as u32;
                let y = self.eval_const_i64(&a.args[1])? as u32;
                let z = self.eval_const_i64(&a.args[2])? as u32;
                if x == 0 || y == 0 || z == 0 || z > 64 || x.saturating_mul(y).saturating_mul(z) > 1024 {
                    return Err(HlslError::diag(&a.span, "invalid [numthreads] dimensions"));
                }
                self.thread_group = Some([x, y, z]);
            } else if a.name.eq_ignore_ascii_case("earlydepthstencil") {
                if self.profile.stage != Stage::Pixel {
                    return Err(HlslError::diag(&a.span, "[earlydepthstencil] is only valid on a pixel shader"));
                }
                self.early_depth = true;
            } else if a.name.eq_ignore_ascii_case("RootSignature") {
                self.parse_embedded_rootsig(a)?;
            }
        }
        if self.profile.stage == Stage::Compute && self.thread_group.is_none() {
            return Err(HlslError::diag(&func.span, "compute entrypoint requires [numthreads(x, y, z)]"));
        }

        let body = func.body.as_ref().unwrap();
        self.dyn_locals.clear();
        collect_dyn_indexed_names(body, &self.const_scalars, &mut self.dyn_locals);
        self.scopes.push(HashMap::new());
        let mut out_params = Vec::new();
        for p in &func.params {
            let pty = self.resolve_with_dims(&p.ty, &p.dims)?;
            let slots = pty.reg_slots(&self.env);
            let reg = self.alloc_temps(slots);
            self.zero_temps(reg, slots);
            let sem = Self::find_semantic(&p.bindings).map(|(s, _)| s);
            if matches!(p.dir, ParamDir::In | ParamDir::InOut) {
                if p.ty.quals.is_uniform {
                    return Err(HlslError::unsupported(&p.span, "uniform entrypoint parameter"));
                }
                self.bind_entry_input(&pty, reg, sem.as_deref(), p.ty.quals.interp, &p.span)?;
            }
            if matches!(p.dir, ParamDir::Out | ParamDir::InOut) {
                out_params.push((reg, pty.clone(), p.bindings.clone(), p.span.clone()));
            }
            if !p.name.is_empty() {
                self.insert_local(p.name.clone(), Symbol::Local { reg, ty: pty });
            }
        }
        self.entry_out_params = out_params;

        let ret_ty = self.env.resolve(&func.ret)?;
        let ret_reg = if ret_ty != Type::Void {
            let slots = ret_ty.reg_slots(&self.env);
            let r = self.alloc_temps(slots);
            self.zero_temps(r, slots);
            r
        } else {
            0
        };
        let ret_sem = Self::find_semantic(&func.ret_bindings).map(|(s, _)| s);
        let mut entry_outputs: Vec<(u32, Type, Option<String>, Span)> = Vec::new();
        if ret_ty != Type::Void {
            entry_outputs.push((ret_reg, ret_ty.clone(), ret_sem, func.span.clone()));
        }
        for (reg, ty, binds, sp) in &self.entry_out_params {
            entry_outputs.push((*reg, ty.clone(), Self::find_semantic(binds).map(|(s, _)| s), sp.clone()));
        }
        for (_, ty, sem, sp) in &entry_outputs {
            self.declare_entry_output(ty, sem.as_deref(), sp)?;
        }

        // Copy inputs into entry parameter temps before running body.
        for d in &self.in_decls {
            let src = if let Some(k) = d.scalar_sys {
                Opnd::sys0_scalar(k)
            } else if d.reg_kind == REG_INPUT {
                Opnd::reg_swiz(REG_INPUT, d.reg_idx, SWIZ_XYZW, Mod::None)
            } else {
                Opnd::sys0_swiz(d.reg_kind, SWIZ_XYZW)
            };
            self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d.dst_temp, d.mask), src], &[]);
        }

        self.run_entry_body(body, ret_ty, ret_reg, &entry_outputs, &func.span)?;
        self.scopes.pop();
        Ok(())
    }

    fn bind_entry_input(
        &mut self,
        ty: &Type,
        reg: u32,
        sem: Option<&str>,
        interp: Interp,
        span: &Span,
    ) -> Result<(), HlslError> {
        match ty {
            Type::Struct(id) => {
                let fields = self.env.structs[*id].fields.clone();
                for f in fields {
                    let eff_interp = if f.interp != Interp::default() { f.interp } else { interp };
                    self.bind_entry_input(&f.ty, reg + f.reg_offset, f.semantic.as_deref(), eff_interp, span)?;
                }
                Ok(())
            }
            Type::Scalar(s) | Type::Vec(s, _) => {
                let n = ty.lanes().unwrap();
                let mask = mask_for(n);
                let Some(raw) = sem else {
                    return Err(HlslError::diag(span, "entrypoint input requires a semantic"));
                };
                let (sname, sidx) = split_semantic(raw);
                let up = sname.to_ascii_uppercase();
                if self.profile.stage == Stage::Compute {
                    let (rk, dcl_mask, scalar_sys) = match up.as_str() {
                        "SV_DISPATCHTHREADID" => (REG_DISPATCH_ID, 7, false),
                        "SV_GROUPID" => (REG_GROUP_ID, 7, false),
                        "SV_GROUPTHREADID" => (REG_THREAD_ID, 7, false),
                        "SV_GROUPINDEX" => (REG_FLAT_ID, 1, true),
                        _ => return Err(HlslError::diag(span, format!("unsupported compute input semantic '{raw}'"))),
                    };
                    let first = self.used_cs_sys.insert(rk);
                    if first {
                        self.in_decls.push(InputDecl {
                            reg_kind: rk,
                            reg_idx: 0,
                            dim0: None,
                            mask: mask & dcl_mask,
                            dcl_op: op::DCL_INPUT,
                            dcl_flags: 0,
                            sysval: None,
                            scalar_sys: scalar_sys.then_some(rk),
                            dst_temp: reg,
                        });
                    } else {
                        // Already declared; widen mask if needed and emit mov later via extra entry? Simplest: reject duplicate semantic.
                        return Err(HlslError::diag(span, format!("duplicate compute input semantic '{raw}'")));
                    }
                    return Ok(());
                }
                let vreg = self.next_in_reg;
                self.next_in_reg += 1;
                let is_ps = self.profile.stage == Stage::Pixel;
                let (sysval, dcl_op, dcl_flags, comp_s) = match (is_ps, up.as_str()) {
                    (false, "SV_VERTEXID") => (6, op::DCL_INPUT_SGV, 0, Scalar::Uint),
                    (false, "SV_INSTANCEID") => (8, op::DCL_INPUT_SGV, 0, Scalar::Uint),
                    (true, "SV_POSITION") => (1, op::DCL_INPUT_PS_SIV, 4 << 11, Scalar::Float),
                    (true, "SV_RENDERTARGETARRAYINDEX") => (4, op::DCL_INPUT_PS_SIV, 1 << 11, Scalar::Uint),
                    (true, "SV_VIEWPORTARRAYINDEX") => (5, op::DCL_INPUT_PS_SIV, 1 << 11, Scalar::Uint),
                    (true, "SV_PRIMITIVEID") => (7, op::DCL_INPUT_PS_SGV, 1 << 11, Scalar::Uint),
                    (true, "SV_ISFRONTFACE") => (9, op::DCL_INPUT_PS_SGV, 1 << 11, Scalar::Uint),
                    (true, "SV_SAMPLEINDEX") => (10, op::DCL_INPUT_PS_SGV, 1 << 11, Scalar::Uint),
                    (true, "SV_COVERAGE" | "SV_INNERCOVERAGE" | "SV_BARYCENTRICS") => {
                        return Err(HlslError::unsupported(span, format!("pixel input semantic '{raw}'")));
                    }
                    (false, _) if up.starts_with("SV_") => {
                        return Err(HlslError::unsupported(span, format!("vertex input semantic '{raw}'")));
                    }
                    (true, _) if up.starts_with("SV_") => {
                        return Err(HlslError::unsupported(span, format!("pixel input semantic '{raw}'")));
                    }
                    (false, _) => (0, op::DCL_INPUT, 0, *s),
                    (true, _) => (0, op::DCL_INPUT_PS, interp.mode(*s == Scalar::Float) << 11, *s),
                };
                self.sig_inputs.push(SigRow {
                    semantic_name: sname,
                    semantic_index: sidx,
                    system_value: sysval,
                    component_type: comp_s.sig_component(),
                    register: vreg,
                    mask,
                    rw_mask: mask,
                });
                self.in_decls.push(InputDecl {
                    reg_kind: REG_INPUT,
                    reg_idx: vreg,
                    dim0: None,
                    mask,
                    dcl_op,
                    dcl_flags,
                    sysval: if sysval != 0 { Some(sysval) } else { None },
                    scalar_sys: None,
                    dst_temp: reg,
                });
                Ok(())
            }
            _ => Err(HlslError::unsupported(span, "array or matrix in shader signature")),
        }
    }

    pub(super) fn declare_entry_output(&mut self, ty: &Type, sem: Option<&str>, span: &Span) -> Result<(), HlslError> {
        match ty {
            Type::Struct(id) => {
                let fields = self.env.structs[*id].fields.clone();
                for f in fields {
                    self.declare_entry_output(&f.ty, f.semantic.as_deref(), span)?;
                }
                Ok(())
            }
            Type::Scalar(s) | Type::Vec(s, _) => {
                if self.profile.stage == Stage::Compute {
                    return Err(HlslError::diag(span, "compute entrypoint must return void"));
                }
                let n = ty.lanes().unwrap();
                let mask = mask_for(n);
                let Some(raw) = sem else {
                    return Err(HlslError::diag(span, "entrypoint output requires a semantic"));
                };
                let (sname, sidx) = split_semantic(raw);
                let up = sname.to_ascii_uppercase();
                let is_ps = self.profile.stage == Stage::Pixel;
                let (oreg, sysval, dcl_op, trailing_sv, comp_s) = match (is_ps, up.as_str()) {
                    (false, "SV_POSITION") => {
                        let r = self.next_out_reg;
                        self.next_out_reg += 1;
                        (r, 1, op::DCL_OUTPUT_SIV, Some(1), Scalar::Float)
                    }
                    (false, "SV_RENDERTARGETARRAYINDEX") => {
                        let r = self.next_out_reg;
                        self.next_out_reg += 1;
                        (r, 4, op::DCL_OUTPUT_SIV, Some(4), Scalar::Uint)
                    }
                    (false, "SV_VIEWPORTARRAYINDEX") => {
                        let r = self.next_out_reg;
                        self.next_out_reg += 1;
                        (r, 5, op::DCL_OUTPUT_SIV, Some(5), Scalar::Uint)
                    }
                    (true, "SV_TARGET") => {
                        if sidx >= 8 {
                            return Err(HlslError::diag(span, "SV_Target index must be 0..7"));
                        }
                        // native_dxbc requires SV_TargetN to occupy oN.
                        (sidx, 64, op::DCL_OUTPUT, None, *s)
                    }
                    (true, "SV_DEPTH") => (u32::MAX, 65, op::DCL_OUTPUT, None, Scalar::Float),
                    (true, "SV_DEPTHGREATEREQUAL" | "SV_DEPTHLESSEQUAL" | "SV_COVERAGE" | "SV_STENCILREF") => {
                        return Err(HlslError::unsupported(span, format!("pixel output semantic '{raw}'")));
                    }
                    (false, _) if up.starts_with("SV_") => {
                        return Err(HlslError::unsupported(span, format!("vertex output semantic '{raw}'")));
                    }
                    (true, _) => {
                        return Err(HlslError::diag(span, format!("invalid pixel output semantic '{raw}'")));
                    }
                    (false, _) => {
                        let r = self.next_out_reg;
                        self.next_out_reg += 1;
                        (r, 0, op::DCL_OUTPUT, None, *s)
                    }
                };
                if self.sig_outputs.iter().any(|r| r.register == oreg && r.mask & mask != 0) {
                    return Err(HlslError::diag(span, format!("duplicate output semantic '{raw}'")));
                }
                self.sig_outputs.push(SigRow {
                    semantic_name: sname,
                    semantic_index: sidx,
                    system_value: sysval,
                    component_type: comp_s.sig_component(),
                    register: oreg,
                    mask,
                    rw_mask: 0,
                });
                self.out_decls.push(OutputDecl { reg_idx: oreg, mask, dcl_op, sysval: trailing_sv });
                Ok(())
            }
            _ => Err(HlslError::unsupported(span, "array or matrix in shader output signature")),
        }
    }

    fn copy_outputs_flat(&mut self, ty: &Type, reg: u32, idx: &mut usize) {
        match ty {
            Type::Struct(id) => {
                let fields = self.env.structs[*id].fields.clone();
                for f in fields {
                    self.copy_outputs_flat(&f.ty, reg + f.reg_offset, idx);
                }
            }
            Type::Array(elem, n) => {
                let er = elem.reg_slots(&self.env);
                for i in 0..*n {
                    self.copy_outputs_flat(elem, reg + i * er, idx);
                }
            }
            Type::Scalar(_) | Type::Vec(..) => {
                let o = &self.out_decls[*idx];
                *idx += 1;
                let dst = if o.reg_idx == u32::MAX {
                    Opnd::depth_scalar()
                } else {
                    Opnd::reg_mask(REG_OUTPUT, o.reg_idx, o.mask)
                };
                self.code.emit(op::MOV, 0, &[dst, Opnd::tmp_src(reg, SWIZ_XYZW)], &[]);
            }
            _ => {}
        }
    }

    fn emit_entry_epilogue(&mut self, outputs: &[(u32, Type, Option<String>, Span)]) -> Result<(), HlslError> {
        let mut idx = 0usize;
        for (reg, ty, _, _) in outputs {
            self.copy_outputs_flat(ty, *reg, &mut idx);
        }
        self.code.emit(op::RET, 0, &[], &[]);
        Ok(())
    }

    pub(super) fn emit_io_and_temp_decls(&self, hdr: &mut CodeBuf) {
        for d in &self.in_decls {
            let opnd = if let Some(k) = d.scalar_sys {
                Opnd::sys0_scalar(k)
            } else if let Some(d0) = d.dim0 {
                Opnd::reg2_mask(d.reg_kind, d0, d.reg_idx, d.mask)
            } else if matches!(d.reg_kind, REG_INPUT | REG_VPC) {
                Opnd::reg_mask(d.reg_kind, d.reg_idx, d.mask)
            } else {
                Opnd::sys0_mask(d.reg_kind, d.mask)
            };
            let extra: &[u32] = match &d.sysval {
                Some(sv) => std::slice::from_ref(sv),
                None => &[],
            };
            hdr.emit(d.dcl_op, d.dcl_flags, &[opnd], extra);
        }
        for o in &self.out_decls {
            let opnd = if o.reg_idx == u32::MAX {
                Opnd::depth_scalar()
            } else {
                Opnd::reg_mask(REG_OUTPUT, o.reg_idx, o.mask)
            };
            let extra: &[u32] = match &o.sysval {
                Some(sv) => std::slice::from_ref(sv),
                None => &[],
            };
            hdr.emit(o.dcl_op, 0, &[opnd], extra);
        }
        if self.next_temp > 0 {
            hdr.emit(op::DCL_TEMPS, 0, &[], &[self.next_temp]);
        }
        for (slot, &(count, comps)) in self.xtemps.iter().enumerate() {
            hdr.emit(op::DCL_INDEXABLE_TEMP, 0, &[], &[slot as u32, count, comps]);
        }
    }

    fn finish(&self, flags1: u32) -> Result<Vec<u8>, HlslError> {
        if self.next_temp > 4096 {
            return Err(HlslError::Diagnostic(format!("error: shader uses {} temps (max 4096)", self.next_temp)));
        }
        let mut hdr = CodeBuf::new();
        if self.profile.stage == Stage::Hull {
            hdr.emit(op::HS_DECLS, 0, &[], &[]);
        }
        let mut gflags = 0u32;
        if self.early_depth {
            gflags |= 0x2000;
        }
        if self.resources.iter().any(|r| {
            r.used
                && matches!(
                    r.kind,
                    ResKind::StructuredBuffer { .. }
                        | ResKind::ByteAddressBuffer
                        | ResKind::RwStructuredBuffer { .. }
                        | ResKind::AppendStructuredBuffer { .. }
                        | ResKind::ConsumeStructuredBuffer { .. }
                        | ResKind::RwByteAddressBuffer
                )
        }) {
            gflags |= 0x4000;
        }
        if gflags != 0 {
            hdr.emit(op::DCL_GLOBAL_FLAGS, gflags, &[], &[]);
        }
        if !self.icb_data.is_empty() {
            if self.icb_data.len() > 4096 {
                return Err(HlslError::Diagnostic("error: static constant buffer exceeds 4096 vectors".into()));
            }
            hdr.emit_icb(&self.icb_data);
        }
        let mut cb_metas = Vec::new();
        for cb in &self.cbs {
            if !cb.used {
                continue;
            }
            hdr.emit(op::DCL_CB, if cb.dynamic { 0x800 } else { 0 }, &[Opnd::cb_decl(cb.slot, cb.vectors)], &[]);
            cb_metas.push(CbMeta { name: cb.name.clone(), slot: cb.slot, vectors: cb.vectors, vars: cb.vars.clone() });
        }
        let mut res_metas = Vec::new();
        for r in &self.resources {
            if !r.used {
                continue;
            }
            match &r.kind {
                ResKind::Sampler | ResKind::SamplerComparison => hdr.emit(op::DCL_SAMPLER, 0, &[Opnd::reg_none(REG_SAMPLER, r.slot)], &[]),
                ResKind::Stream { .. } | ResKind::InputPatch { .. } | ResKind::OutputPatch { .. } => continue,
                ResKind::Buffer { elem, .. } => hdr.emit(op::DCL_RESOURCE, 1 << 11, &[Opnd::reg_none(REG_RESOURCE, r.slot)], &[elem.res_return_word()]),
                ResKind::Texture2D { elem, .. } => hdr.emit(op::DCL_RESOURCE, 3 << 11, &[Opnd::reg_none(REG_RESOURCE, r.slot)], &[elem.res_return_word()]),
                ResKind::TextureCube { elem, .. } => hdr.emit(op::DCL_RESOURCE, 6 << 11, &[Opnd::reg_none(REG_RESOURCE, r.slot)], &[elem.res_return_word()]),
                ResKind::Texture2DArray { elem, .. } => hdr.emit(op::DCL_RESOURCE, 8 << 11, &[Opnd::reg_none(REG_RESOURCE, r.slot)], &[elem.res_return_word()]),
                ResKind::ByteAddressBuffer => hdr.emit(op::DCL_RESOURCE_RAW, 0, &[Opnd::reg_none(REG_RESOURCE, r.slot)], &[]),
                ResKind::StructuredBuffer { .. } => hdr.emit(op::DCL_RESOURCE_STRUCTURED, 0, &[Opnd::reg_none(REG_RESOURCE, r.slot)], &[r.stride]),
                ResKind::RwBuffer { elem, .. } => hdr.emit(op::DCL_UAV_TYPED, 1 << 11, &[Opnd::reg_none(REG_UAV, r.slot)], &[elem.res_return_word()]),
                ResKind::RwTexture2D { elem, .. } => hdr.emit(op::DCL_UAV_TYPED, 3 << 11, &[Opnd::reg_none(REG_UAV, r.slot)], &[elem.res_return_word()]),
                ResKind::RwTexture2DArray { elem, .. } => hdr.emit(op::DCL_UAV_TYPED, 8 << 11, &[Opnd::reg_none(REG_UAV, r.slot)], &[elem.res_return_word()]),
                ResKind::RwByteAddressBuffer => hdr.emit(op::DCL_UAV_RAW, 0, &[Opnd::reg_none(REG_UAV, r.slot)], &[]),
                ResKind::RwStructuredBuffer { .. }
                | ResKind::AppendStructuredBuffer { .. }
                | ResKind::ConsumeStructuredBuffer { .. } => {
                    let flags = if r.has_opc || r.used_counter { op::OPC_COUNTER } else { 0 };
                    hdr.emit(op::DCL_UAV_STRUCTURED, flags, &[Opnd::reg_none(REG_UAV, r.slot)], &[r.stride]);
                }
            }
            res_metas.push(ResMeta {
                name: r.name.clone(),
                slot: r.slot,
                kind: r.kind.clone(),
                used_counter: r.used_counter,
                has_opc: r.has_opc,
                stride: r.stride,
            });
        }
        for sh in &self.shared {
            hdr.emit(op::DCL_TGSM_RAW, 0, &[Opnd::reg_none(REG_TGSM, sh.id)], &[sh.bytes]);
        }
        if let Some(ref gs) = self.gs {
            hdr.emit(op::DCL_GS_INPUT_PRIM, gs.input_prim << 11, &[], &[]);
            hdr.emit(op::DCL_GS_OUTPUT_TOPO, gs.output_topo << 11, &[], &[]);
            hdr.emit(op::DCL_MAX_OUT, 0, &[], &[gs.max_verts]);
            if let Some(k) = gs.instances {
                hdr.emit(op::DCL_GS_INSTANCES, 0, &[], &[k]);
            }
        }
        if let Some(ref t) = self.tess {
            hdr.emit(op::DCL_IN_CP_COUNT, t.in_cp << 11, &[], &[]);
            if self.profile.stage == Stage::Hull {
                hdr.emit(op::DCL_OUT_CP_COUNT, t.out_cp << 11, &[], &[]);
            }
            hdr.emit(op::DCL_TESS_DOMAIN, t.domain << 11, &[], &[]);
            if self.profile.stage == Stage::Hull {
                hdr.emit(op::DCL_TESS_PARTITIONING, t.partitioning << 11, &[], &[]);
                hdr.emit(op::DCL_TESS_OUT_PRIM, t.output_prim << 11, &[], &[]);
                if let Some(mf) = t.max_tessfactor {
                    hdr.emit(op::DCL_HS_MAX_TESSFACTOR, 0, &[], &[mf.to_bits()]);
                }
            }
        }
        if self.profile.stage != Stage::Hull {
            self.emit_io_and_temp_decls(&mut hdr);
        }
        if let Some([x, y, z]) = self.thread_group {
            hdr.emit(op::DCL_THREAD_GROUP, 0, &[], &[x, y, z]);
        }
        let cb_refs: Vec<&CbMeta> = cb_metas.iter().collect();
        let res_refs: Vec<&ResMeta> = res_metas.iter().collect();
        encode::finalize_dxbc(
            self.profile,
            flags1,
            &self.sig_inputs,
            &self.sig_outputs,
            &self.sig_patch_constants,
            self.embedded_rts0.as_deref(),
            &cb_refs,
            &res_refs,
            &self.env,
            &hdr.words,
            &self.code.words,
        )
        .ok_or_else(|| HlslError::Diagnostic("error: failed to build signed DXBC container".into()))
    }

    // -----------------------------------------------------------------------
    // Statements
    // -----------------------------------------------------------------------

    fn lower_stmt(&mut self, stmt: &Stmt) -> Result<(), HlslError> {
        self.last_stmt_exited = false;
        match stmt {
            Stmt::Empty => Ok(()),
            Stmt::Block(stmts) => {
                self.scopes.push(HashMap::new());
                for s in stmts {
                    self.lower_stmt(s)?;
                    if self.last_stmt_exited {
                        break;
                    }
                }
                self.scopes.pop();
                Ok(())
            }
            Stmt::Vars(decls) => {
                for d in decls {
                    let (ty, _) = self.resolve_static_global(d)?;
                    if d.ty.quals.is_static && d.ty.quals.is_const {
                        self.register_const(&d.name, ty, d.init.clone(), &d.span)?;
                        continue;
                    }
                    let slots = ty.reg_slots(&self.env);
                    if self.dyn_locals.contains(&d.name) && contains_array(&ty, &self.env) {
                        let slot = self.alloc_xtemp(slots, &d.span)?;
                        if let Some(ref init) = d.init {
                            let tmp = self.alloc_temps(slots);
                            self.zero_temps(tmp, slots);
                            self.init_temp(&ty, tmp, init, &d.span)?;
                            for i in 0..slots {
                                self.code.emit(op::MOV, 0, &[Opnd::xtemp_dst(slot, i, 15, None), Opnd::tmp_src(tmp + i, SWIZ_XYZW)], &[]);
                            }
                        } else if slots <= 64 {
                            for i in 0..slots {
                                self.code.emit(op::MOV, 0, &[Opnd::xtemp_dst(slot, i, 15, None), Opnd::imm1(0)], &[]);
                            }
                        }
                        self.insert_local(d.name.clone(), Symbol::IdxLocal { slot, ty });
                    } else {
                        let reg = self.alloc_temps(slots);
                        self.zero_temps(reg, slots);
                        if let Some(ref init) = d.init {
                            self.init_temp(&ty, reg, init, &d.span)?;
                        }
                        self.insert_local(d.name.clone(), Symbol::Local { reg, ty });
                    }
                }
                Ok(())
            }
            Stmt::Expr(e) => {
                let _ = self.lower_expr(e)?;
                Ok(())
            }
            Stmt::If { cond, then_br, else_br, span } => {
                let c = self.lower_bool_scalar(cond, span)?;
                self.code.emit(op::IF, op::TEST_NZ, &[Opnd::tmp_sel1(c, 0)], &[]);
                self.lower_stmt(then_br)?;
                let then_exit = self.last_stmt_exited;
                let else_exit = if let Some(eb) = else_br {
                    self.code.emit(op::ELSE, 0, &[], &[]);
                    self.lower_stmt(eb)?;
                    self.last_stmt_exited
                } else {
                    false
                };
                self.code.emit(op::ENDIF, 0, &[], &[]);
                self.last_stmt_exited = then_exit && else_exit;
                Ok(())
            }
            Stmt::While { cond, body, span } => {
                self.code.emit(op::LOOP, 0, &[], &[]);
                self.ctrl_stack.push(CtrlKind::Loop { step: None, do_cond: None });
                let c = self.lower_bool_scalar(cond, span)?;
                self.code.emit(op::BREAKC, 0, &[Opnd::tmp_sel1(c, 0)], &[]);
                self.lower_stmt(body)?;
                self.ctrl_stack.pop();
                self.code.emit(op::ENDLOOP, 0, &[], &[]);
                self.emit_propagate_ret_flag();
                self.last_stmt_exited = false;
                Ok(())
            }
            Stmt::DoWhile { body, cond, span } => {
                self.code.emit(op::LOOP, 0, &[], &[]);
                self.ctrl_stack.push(CtrlKind::Loop { step: None, do_cond: Some(cond.clone()) });
                self.lower_stmt(body)?;
                let c = self.lower_bool_scalar(cond, span)?;
                self.code.emit(op::BREAKC, 0, &[Opnd::tmp_sel1(c, 0)], &[]);
                self.ctrl_stack.pop();
                self.code.emit(op::ENDLOOP, 0, &[], &[]);
                self.emit_propagate_ret_flag();
                self.last_stmt_exited = false;
                Ok(())
            }
            Stmt::For { init, cond, step, body, span } => {
                self.scopes.push(HashMap::new());
                if let Some(i) = init {
                    self.lower_stmt(i)?;
                }
                self.code.emit(op::LOOP, 0, &[], &[]);
                self.ctrl_stack.push(CtrlKind::Loop { step: step.clone(), do_cond: None });
                if let Some(c) = cond {
                    let b = self.lower_bool_scalar(c, span)?;
                    self.code.emit(op::BREAKC, 0, &[Opnd::tmp_sel1(b, 0)], &[]);
                }
                self.lower_stmt(body)?;
                if !self.last_stmt_exited {
                    if let Some(st) = step {
                        let _ = self.lower_expr(st)?;
                    }
                }
                self.ctrl_stack.pop();
                self.code.emit(op::ENDLOOP, 0, &[], &[]);
                self.scopes.pop();
                self.emit_propagate_ret_flag();
                self.last_stmt_exited = false;
                Ok(())
            }
            Stmt::Switch { expr, cases, span } => {
                let v = self.lower_as(expr, &Type::Scalar(Scalar::Int), span)?;
                self.code.emit(op::SWITCH, 0, &[Opnd::tmp_sel1(v.reg, 0)], &[]);
                self.ctrl_stack.push(CtrlKind::Switch);
                let mut seen = HashSet::new();
                for (ci, c) in cases.iter().enumerate() {
                    let lbl = match &c.label {
                        Some(le) => {
                            let val = self.eval_const_i64(le)? as u32;
                            if !seen.insert(Some(val)) {
                                return Err(HlslError::diag(&c.span, "duplicate switch case label"));
                            }
                            self.code.emit(op::CASE, 0, &[Opnd::imm1(val)], &[]);
                            Some(val)
                        }
                        None => {
                            if !seen.insert(None) {
                                return Err(HlslError::diag(&c.span, "duplicate default label"));
                            }
                            self.code.emit(op::DEFAULT, 0, &[], &[]);
                            None
                        }
                    };
                    let _ = lbl;
                    if c.stmts.is_empty() {
                        continue;
                    }
                    let mut exited = false;
                    let mut ended_with_jump = false;
                    for s in &c.stmts {
                        self.lower_stmt(s)?;
                        exited = self.last_stmt_exited;
                        ended_with_jump = matches!(s, Stmt::Break(_) | Stmt::Continue(_) | Stmt::Return(..));
                        if exited {
                            break;
                        }
                    }
                    if ci + 1 < cases.len() {
                        if !exited {
                            return Err(HlslError::diag(&c.span, "switch case fallthrough is not allowed in HLSL"));
                        }
                        if !ended_with_jump {
                            // e.g. exhaustive if/else return ending in endif: native_dxbc needs an explicit break before the next label.
                            self.code.emit(op::BREAK, 0, &[], &[]);
                        }
                    }
                }
                self.ctrl_stack.pop();
                self.code.emit(op::ENDSWITCH, 0, &[], &[]);
                self.emit_propagate_ret_flag();
                self.last_stmt_exited = false;
                Ok(())
            }
            Stmt::Break(span) => {
                if !self.ctrl_stack.iter().any(|k| matches!(k, CtrlKind::Loop { .. } | CtrlKind::Switch)) {
                    return Err(HlslError::diag(span, "break outside loop or switch"));
                }
                self.code.emit(op::BREAK, 0, &[], &[]);
                self.last_stmt_exited = true;
                Ok(())
            }
            Stmt::Continue(span) => {
                let target = self.ctrl_stack.iter().rev().find_map(|k| match k {
                    CtrlKind::Loop { step, do_cond } => Some((step.clone(), do_cond.clone())),
                    _ => None,
                });
                let Some((step, do_cond)) = target else {
                    return Err(HlslError::diag(span, "continue outside loop"));
                };
                if let Some(st) = step {
                    let _ = self.lower_expr(&st)?;
                }
                if let Some(dc) = do_cond {
                    let c = self.lower_bool_scalar(&dc, span)?;
                    self.code.emit(op::BREAKC, 0, &[Opnd::tmp_sel1(c, 0)], &[]);
                }
                self.code.emit(op::CONTINUE, 0, &[], &[]);
                self.last_stmt_exited = true;
                Ok(())
            }
            Stmt::Discard(span) => {
                if self.profile.stage != Stage::Pixel {
                    return Err(HlslError::diag(span, "discard is only valid in a pixel shader"));
                }
                self.code.emit(op::DISCARD, op::TEST_NZ, &[Opnd::imm1(1)], &[]);
                self.last_stmt_exited = false;
                Ok(())
            }
            Stmt::Return(expr, span) => {
                let is_entry = self.call_frames.len() == 1;
                let frame_ret_ty = self.call_frames.last().unwrap().ret_ty.clone();
                let frame_ret_reg = self.call_frames.last().unwrap().ret_reg;
                let frame_wrapped = self.call_frames.last().unwrap().wrapped;
                let frame_ret_flag = self.call_frames.last().unwrap().ret_flag;
                let frame_depth = self.call_frames.last().unwrap().loop_depth_at_entry;
                match (expr, frame_ret_ty == Type::Void) {
                    (None, true) => {}
                    (Some(e), false) => {
                        let v = self.lower_expr(e)?;
                        let cv = self.convert_val(v, &frame_ret_ty, span)?;
                        let slots = frame_ret_ty.reg_slots(&self.env);
                        self.copy_temps(frame_ret_reg, cv.reg, slots);
                    }
                    (Some(_), true) => return Err(HlslError::diag(span, "void function cannot return a value")),
                    (None, false) => return Err(HlslError::diag(span, "non-void function must return a value")),
                }
                if is_entry {
                    let mut idx = 0usize;
                    if frame_ret_ty != Type::Void {
                        self.copy_outputs_flat(&frame_ret_ty, frame_ret_reg, &mut idx);
                    }
                    let outs = self.entry_out_params.clone();
                    for (reg, ty, _, _) in outs {
                        self.copy_outputs_flat(&ty, reg, &mut idx);
                    }
                    self.code.emit(op::RET, 0, &[], &[]);
                } else if frame_wrapped {
                    if let Some(rf) = frame_ret_flag {
                        if self.ctrl_stack.len() > frame_depth + 1 {
                            self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(rf, 1), Opnd::imm1(1)], &[]);
                        }
                    }
                    self.code.emit(op::BREAK, 0, &[], &[]);
                }
                self.last_stmt_exited = true;
                Ok(())
            }
        }
    }

    fn emit_propagate_ret_flag(&mut self) {
        if let Some(f) = self.call_frames.last() {
            if let Some(rf) = f.ret_flag {
                if self.ctrl_stack.len() > f.loop_depth_at_entry {
                    self.code.emit(op::BREAKC, op::TEST_NZ, &[Opnd::tmp_sel1(rf, 0)], &[]);
                }
            }
        }
    }

    fn init_temp(&mut self, ty: &Type, reg: u32, init: &Expr, span: &Span) -> Result<(), HlslError> {
        if let ExprKind::InitList(elems) = &init.kind {
            if let Type::Array(elem_ty, n) = ty {
                let er = elem_ty.reg_slots(&self.env);
                for (i, e) in elems.iter().take(*n as usize).enumerate() {
                    self.init_temp(elem_ty, reg + (i as u32) * er, e, span)?;
                }
                return Ok(());
            }
            if let Type::Struct(id) = ty {
                let fields = self.env.structs[*id].fields.clone();
                for (f, e) in fields.iter().zip(elems.iter()) {
                    self.init_temp(&f.ty, reg + f.reg_offset, e, span)?;
                }
                return Ok(());
            }
            // Numeric initializer list (e.g. float4 x = {1, 2, 3, 4};)
            let v = self.lower_constructor(ty, elems, span)?;
            self.copy_temps(reg, v.reg, ty.reg_slots(&self.env));
            return Ok(());
        }
        let v = self.lower_expr(init)?;
        let cv = self.convert_val(v, ty, span)?;
        self.copy_temps(reg, cv.reg, ty.reg_slots(&self.env));
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Expressions
    // -----------------------------------------------------------------------

    fn lower_bool_scalar(&mut self, e: &Expr, span: &Span) -> Result<u32, HlslError> {
        let v = self.lower_expr(e)?;
        if v.ty.lanes() != Some(1) {
            return Err(HlslError::diag(span, "condition must be a scalar"));
        }
        let b = self.convert_val(v, &Type::Scalar(Scalar::Bool), span)?;
        Ok(b.reg)
    }

    pub(super) fn lower_expr(&mut self, e: &Expr) -> Result<Val, HlslError> {
        match &e.kind {
            ExprKind::Int(v) => Ok(Val::new(self.imm_u32((*v as i32) as u32), Type::Scalar(Scalar::Int))),
            ExprKind::Uint(v) => Ok(Val::new(self.imm_u32(*v as u32), Type::Scalar(Scalar::Uint))),
            ExprKind::Float(v) => Ok(Val::new(self.imm_f32(*v as f32), Type::Scalar(Scalar::Float))),
            ExprKind::Bool(v) => Ok(Val::new(self.imm_u32(if *v { u32::MAX } else { 0 }), Type::Scalar(Scalar::Bool))),
            ExprKind::Str(_) => Err(HlslError::unsupported(&e.span, "string literal expression")),
            ExprKind::InitList(_) => Err(HlslError::diag(&e.span, "unexpected initializer list")),
            ExprKind::Ident(name) => {
                if let Some(Symbol::Const(ConstVal::Scalar(s, b))) = self.lookup(name).cloned() {
                    return Ok(Val::new(self.imm_u32(b), Type::Scalar(s)));
                }
                let p = self.lower_place(e)?;
                self.load_place(&p, &e.span)
            }
            ExprKind::Member { .. } | ExprKind::Index { .. } => {
                let save_words = self.code.words.len();
                let save_op = self.code.last_opcode;
                if let Ok(p) = self.lower_place(e) {
                    self.load_place(&p, &e.span)
                } else {
                    self.code.words.truncate(save_words);
                    self.code.last_opcode = save_op;
                    self.lower_rvalue_postfix(e)
                }
            }
            ExprKind::Unary(uop, sub) => self.lower_unary(*uop, sub, &e.span),
            ExprKind::Binary(BinOp::Comma, a, b) => {
                let _ = self.lower_expr(a)?;
                self.lower_expr(b)
            }
            ExprKind::Binary(bop, a, b) => {
                let va = self.lower_expr(a)?;
                let vb = self.lower_expr(b)?;
                self.lower_bin_vals(*bop, va, vb, &e.span)
            }
            ExprKind::Assign(aop, lhs, rhs) => self.lower_assign(*aop, lhs, rhs, &e.span),
            ExprKind::Ternary(c, t, f) => self.lower_ternary(c, t, f, &e.span),
            ExprKind::Cast(spec, sub) => {
                let dst_ty = self.env.resolve(spec)?;
                // HLSL idiom: `(MyStruct)0` or `(float4)0` zero-initializes any aggregate.
                if matches!(dst_ty, Type::Struct(_) | Type::Array(..)) {
                    if let Ok((_, 0)) = self.eval_const_any(sub) {
                        let r = self.alloc_temps(dst_ty.reg_slots(&self.env));
                        self.zero_temps(r, dst_ty.reg_slots(&self.env));
                        return Ok(Val::new(r, dst_ty));
                    }
                }
                let v = self.lower_expr(sub)?;
                self.convert_val(v, &dst_ty, &e.span)
            }
            ExprKind::Call { callee, args } => {
                if let Some(ty) = parse_builtin_numeric(callee).or_else(|| self.env.typedefs.get(callee).cloned()) {
                    return self.lower_constructor(&ty, args, &e.span);
                }
                if let Some(v) = self.lower_intrinsic(callee, args, &e.span)? {
                    return Ok(v);
                }
                self.lower_user_call(callee, args, &e.span)
            }
            ExprKind::Method { obj, name, args } => {
                if let ExprKind::Ident(vname) = &obj.kind {
                    if let Some(Symbol::Stream { elem }) = self.lookup(vname).cloned() {
                        return match name.as_str() {
                            "Append" => {
                                if args.len() != 1 {
                                    return Err(HlslError::diag(&e.span, "Append expects 1 argument"));
                                }
                                let v = self.lower_as(&args[0], &elem, &e.span)?;
                                let mut idx = 0usize;
                                self.copy_outputs_flat(&elem, v.reg, &mut idx);
                                self.code.emit(op::EMIT, 0, &[], &[]);
                                Ok(Val::void())
                            }
                            "RestartStrip" => {
                                if !args.is_empty() {
                                    return Err(HlslError::diag(&e.span, "RestartStrip expects 0 arguments"));
                                }
                                self.code.emit(op::CUT, 0, &[], &[]);
                                Ok(Val::void())
                            }
                            _ => Err(HlslError::diag(&e.span, format!("unknown stream method '.{name}()'"))),
                        };
                    }
                }
                if let Ok(Place::Resource(ri)) = self.lower_place(obj) {
                    return self.lower_resource_method(ri, name, args, &e.span);
                }
                Err(HlslError::unsupported(&e.span, format!("method call '.{name}()'")))
            }
        }
    }

    fn lower_rvalue_postfix(&mut self, e: &Expr) -> Result<Val, HlslError> {
        match &e.kind {
            ExprKind::Member { obj, name } => {
                let v = self.lower_expr(obj)?;
                self.extract_member_val(v, name, &e.span)
            }
            ExprKind::Index { obj, index } => {
                let v = self.lower_expr(obj)?;
                let idx_const = self.eval_const_i64(index).ok();
                match v.ty {
                    Type::Vec(s, n) => {
                        if let Some(k) = idx_const {
                            let lane = k.clamp(0, i64::from(n - 1)) as u8;
                            let d = self.alloc_temp();
                            self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(v.reg, swiz_splat(lane))], &[]);
                            Ok(Val::new(d, Type::Scalar(s)))
                        } else {
                            let iv = self.lower_as(index, &Type::Scalar(Scalar::Uint), &e.span)?;
                            Ok(Val::new(self.dynamic_vec_extract(v.reg, n, iv.reg), Type::Scalar(s)))
                        }
                    }
                    Type::Mat(s, r, c) => {
                        if let Some(k) = idx_const {
                            let row = k.clamp(0, i64::from(r - 1)) as u32;
                            Ok(Val::new(v.reg + row, Type::vec(s, c)))
                        } else {
                            let iv = self.lower_as(index, &Type::Scalar(Scalar::Uint), &e.span)?;
                            Ok(Val::new(self.dynamic_mat_row_extract(v.reg, r, c, iv.reg), Type::vec(s, c)))
                        }
                    }
                    Type::Array(elem, n) => {
                        let Some(k) = idx_const else {
                            return Err(HlslError::unsupported(&e.span, "dynamic indexing of non-const array value"));
                        };
                        let i = k.clamp(0, i64::from(n - 1)) as u32;
                        Ok(Val::new(v.reg + i * elem.reg_slots(&self.env), *elem))
                    }
                    _ => Err(HlslError::diag(&e.span, "cannot index this type")),
                }
            }
            _ => unreachable!(),
        }
    }

    fn extract_member_val(&mut self, v: Val, name: &str, span: &Span) -> Result<Val, HlslError> {
        match &v.ty {
            Type::Struct(id) => {
                let f = self.env.structs[*id].fields.iter().find(|f| f.name == name)
                    .ok_or_else(|| HlslError::diag(span, format!("unknown struct field '{name}'")))?
                    .clone();
                Ok(Val::new(v.reg + f.reg_offset, f.ty))
            }
            Type::Scalar(s) | Type::Vec(s, _) => {
                let n = v.ty.lanes().unwrap();
                let lanes = parse_swizzle(name, n, span)?;
                let d = self.alloc_temp();
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, mask_for(lanes.len() as u8)), Opnd::tmp_src(v.reg, swiz_from_slice(&lanes))], &[]);
                Ok(Val::new(d, Type::vec(*s, lanes.len() as u8)))
            }
            _ => Err(HlslError::diag(span, format!("cannot access member '.{name}'"))),
        }
    }

    fn dynamic_vec_extract(&mut self, vec_reg: u32, n: u8, idx_reg: u32) -> u32 {
        let mut acc = self.alloc_temp();
        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(acc, 1), Opnd::tmp_src(vec_reg, [0; 4])], &[]);
        for lane in 1..n {
            let cmp = self.alloc_temp();
            let next = self.alloc_temp();
            self.code.emit(op::IEQ, 0, &[Opnd::tmp_dst(cmp, 1), Opnd::tmp_src(idx_reg, [0; 4]), Opnd::imm1(u32::from(lane))], &[]);
            self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(next, 1), Opnd::tmp_src(cmp, [0; 4]), Opnd::tmp_src(vec_reg, swiz_splat(lane)), Opnd::tmp_src(acc, [0; 4])], &[]);
            acc = next;
        }
        acc
    }

    fn dynamic_mat_row_extract(&mut self, mat_reg: u32, r: u8, c: u8, idx_reg: u32) -> u32 {
        let m = mask_for(c);
        let mut acc = self.alloc_temp();
        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(acc, m), Opnd::tmp_src(mat_reg, SWIZ_XYZW)], &[]);
        for row in 1..r {
            let cmp = self.alloc_temp();
            let next = self.alloc_temp();
            self.code.emit(op::IEQ, 0, &[Opnd::tmp_dst(cmp, 1), Opnd::tmp_src(idx_reg, [0; 4]), Opnd::imm1(u32::from(row))], &[]);
            self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(next, m), Opnd::tmp_src(cmp, [0; 4]), Opnd::tmp_src(mat_reg + u32::from(row), SWIZ_XYZW), Opnd::tmp_src(acc, SWIZ_XYZW)], &[]);
            acc = next;
        }
        acc
    }

    pub(super) fn lower_place(&mut self, e: &Expr) -> Result<Place, HlslError> {
        match &e.kind {
            ExprKind::Ident(name) => {
                let sym = self.lookup(name).cloned()
                    .ok_or_else(|| HlslError::diag(&e.span, format!("undeclared identifier '{name}'")))?;
                match sym {
                    Symbol::Local { reg, ty } => Ok(Place::Temp { reg, ty, swiz: None }),
                    Symbol::IdxLocal { slot, ty } => Ok(Place::IdxTemp { slot, base: 0, rel: None, ty, swiz: None }),
                    Symbol::Stream { .. } => Err(HlslError::diag(&e.span, "stream cannot be used as a value")),
                    Symbol::CbVar { cb_idx, var_idx } => {
                        let v = &self.cbs[cb_idx].vars[var_idx];
                        Ok(Place::Cb {
                            cb_idx,
                            var_idx,
                            vec_base: v.offset / 16,
                            lane_off: ((v.offset % 16) / 4) as u8,
                            rel: None,
                            ty: v.ty.clone(),
                            row_major: v.row_major,
                            swiz: None,
                        })
                    }
                    Symbol::Resource(i) => Ok(Place::Resource(i)),
                    Symbol::Shared(i) => {
                        let sh = &self.shared[i];
                        Ok(Place::Shared { tgsm: sh.id, byte_off_const: 0, byte_off_reg: None, ty: sh.ty.clone(), swiz: None })
                    }
                    Symbol::Const(ConstVal::Icb { base, ty }) => Ok(Place::Icb { base, rel: None, ty, swiz: None }),
                    Symbol::Const(ConstVal::Scalar(..)) => Err(HlslError::diag(&e.span, "scalar constant is not addressable")),
                }
            }
            ExprKind::Member { obj, name } => {
                let base = self.lower_place(obj)?;
                let bty = base.ty(&self.resources);
                if let Type::Struct(id) = bty {
                    let f = self.env.structs[id].fields.iter().find(|f| f.name == *name)
                        .ok_or_else(|| HlslError::diag(&e.span, format!("unknown field '{name}'")))?
                        .clone();
                    match base {
                        Place::Temp { reg, .. } => Ok(Place::Temp { reg: reg + f.reg_offset, ty: f.ty, swiz: None }),
                        Place::IdxTemp { slot, base, rel, .. } => Ok(Place::IdxTemp { slot, base: base + f.reg_offset, rel, ty: f.ty, swiz: None }),
                        Place::Cb { cb_idx, var_idx, vec_base, rel, row_major, .. } => {
                            let mut off = 0u32;
                            for sf in &self.env.structs[id].fields {
                                let rm = sf.row_major.unwrap_or(row_major);
                                off = align_cb(off, &sf.ty, &self.env, rm);
                                if sf.name == *name {
                                    return Ok(Place::Cb {
                                        cb_idx,
                                        var_idx,
                                        vec_base: vec_base + off / 16,
                                        lane_off: ((off % 16) / 4) as u8,
                                        rel,
                                        ty: f.ty,
                                        row_major: rm,
                                        swiz: None,
                                    });
                                }
                                off += sf.ty.cb_size(&self.env, rm);
                            }
                            unreachable!()
                        }
                        Place::Icb { base, rel, .. } => Ok(Place::Icb { base: base + f.reg_offset, rel, ty: f.ty, swiz: None }),
                        Place::Buf { res_idx, elem_reg, byte_off, .. } => {
                            let foff = struct_tight_field_offset(&self.env, id, name);
                            Ok(Place::Buf { res_idx, elem_reg, byte_off: byte_off + foff, ty: f.ty, swiz: None })
                        }
                        Place::Shared { tgsm, byte_off_const, byte_off_reg, .. } => {
                            let foff = struct_tight_field_offset(&self.env, id, name);
                            Ok(Place::Shared { tgsm, byte_off_const: byte_off_const + foff, byte_off_reg, ty: f.ty, swiz: None })
                        }
                        _ => Err(HlslError::diag(&e.span, "cannot access field here")),
                    }
                } else if let Some(s) = bty.scalar() {
                    if !bty.is_scalar_or_vec() {
                        return Err(HlslError::diag(&e.span, format!("cannot swizzle '.{name}'")));
                    }
                    let n = bty.lanes().unwrap();
                    let sw = parse_swizzle(name, n, &e.span)?;
                    let new_ty = Type::vec(s, sw.len() as u8);
                    let compose = |prev: Option<Vec<u8>>| -> Vec<u8> {
                        match prev {
                            None => sw.clone(),
                            Some(p) => sw.iter().map(|&i| p[i as usize]).collect(),
                        }
                    };
                    Ok(match base {
                        Place::Temp { reg, swiz, .. } => Place::Temp { reg, ty: new_ty, swiz: Some(compose(swiz)) },
                        Place::IdxTemp { slot, base, rel, swiz, .. } => Place::IdxTemp { slot, base, rel, ty: new_ty, swiz: Some(compose(swiz)) },
                        Place::Cb { cb_idx, var_idx, vec_base, lane_off, rel, row_major, swiz, .. } => {
                            Place::Cb { cb_idx, var_idx, vec_base, lane_off, rel, ty: new_ty, row_major, swiz: Some(compose(swiz)) }
                        }
                        Place::Icb { base, rel, swiz, .. } => Place::Icb { base, rel, ty: new_ty, swiz: Some(compose(swiz)) },
                        Place::Buf { res_idx, elem_reg, byte_off, swiz, .. } => {
                            if swiz.is_some() { return Err(HlslError::diag(&e.span, "nested buffer swizzle not supported")); }
                            Place::Buf { res_idx, elem_reg, byte_off, ty: new_ty, swiz: Some(sw) }
                        }
                        Place::Typed { res_idx, coord_reg, swiz, .. } => {
                            Place::Typed { res_idx, coord_reg, ty: new_ty, swiz: Some(compose(swiz)) }
                        }
                        Place::Shared { tgsm, byte_off_const, byte_off_reg, swiz, .. } => {
                            if swiz.is_some() { return Err(HlslError::diag(&e.span, "nested shared swizzle not supported")); }
                            Place::Shared { tgsm, byte_off_const, byte_off_reg, ty: new_ty, swiz: Some(sw) }
                        }
                        Place::Resource(_) => return Err(HlslError::diag(&e.span, "cannot swizzle resource")),
                    })
                } else {
                    Err(HlslError::diag(&e.span, format!("cannot access member '.{name}'")))
                }
            }
            ExprKind::Index { obj, index } => {
                let base = self.lower_place(obj)?;
                let idx_const = self.eval_const_i64(index).ok();
                match base {
                    Place::Resource(ri) => {
                        let kind = self.resources[ri].kind.clone();
                        match kind {
                            ResKind::StructuredBuffer { elem } | ResKind::RwStructuredBuffer { elem } => {
                                let iv = self.lower_as(index, &Type::Scalar(Scalar::Uint), &e.span)?;
                                Ok(Place::Buf { res_idx: ri, elem_reg: iv.reg, byte_off: 0, ty: *elem, swiz: None })
                            }
                            ResKind::Buffer { elem, comps } | ResKind::RwBuffer { elem, comps } => {
                                let iv = self.lower_as(index, &Type::Scalar(Scalar::Int), &e.span)?;
                                Ok(Place::Typed { res_idx: ri, coord_reg: iv.reg, ty: Type::vec(elem, comps), swiz: None })
                            }
                            ResKind::Texture2D { elem, comps } | ResKind::RwTexture2D { elem, comps } => {
                                let iv = self.lower_as(index, &Type::Vec(Scalar::Int, 2), &e.span)?;
                                Ok(Place::Typed { res_idx: ri, coord_reg: iv.reg, ty: Type::vec(elem, comps), swiz: None })
                            }
                            ResKind::Texture2DArray { elem, comps } | ResKind::RwTexture2DArray { elem, comps } => {
                                let iv = self.lower_as(index, &Type::Vec(Scalar::Int, 3), &e.span)?;
                                Ok(Place::Typed { res_idx: ri, coord_reg: iv.reg, ty: Type::vec(elem, comps), swiz: None })
                            }
                            _ => Err(HlslError::diag(&e.span, "this resource cannot be indexed with []")),
                        }
                    }
                    Place::Temp { reg, ty, swiz } => match ty {
                        Type::Array(elem, n) => {
                            let Some(k) = idx_const else {
                                return Err(HlslError::unsupported(&e.span, "dynamic indexing of non-const local array"));
                            };
                            let i = k.clamp(0, i64::from(n - 1)) as u32;
                            Ok(Place::Temp { reg: reg + i * elem.reg_slots(&self.env), ty: *elem, swiz: None })
                        }
                        Type::Mat(s, r, c) => {
                            let Some(k) = idx_const else {
                                return Err(HlslError::diag(&e.span, "non-constant matrix row index"));
                            };
                            let row = k.clamp(0, i64::from(r - 1)) as u32;
                            Ok(Place::Temp { reg: reg + row, ty: Type::vec(s, c), swiz: None })
                        }
                        Type::Vec(s, n) => {
                            let Some(k) = idx_const else {
                                return Err(HlslError::diag(&e.span, "non-constant vector index"));
                            };
                            let lane = k.clamp(0, i64::from(n - 1)) as u8;
                            let eff = swiz.map_or(lane, |sw| sw[lane as usize]);
                            Ok(Place::Temp { reg, ty: Type::Scalar(s), swiz: Some(vec![eff]) })
                        }
                        _ => Err(HlslError::diag(&e.span, "cannot index this variable")),
                    },
                    Place::IdxTemp { slot, base, rel, ty, swiz } => match ty {
                        Type::Array(elem, _) => {
                            let stride = elem.reg_slots(&self.env);
                            if let Some(k) = idx_const {
                                Ok(Place::IdxTemp { slot, base: base.wrapping_add((k as u32) * stride), rel, ty: *elem, swiz: None })
                            } else {
                                let iv = self.lower_as(index, &Type::Scalar(Scalar::Uint), &e.span)?;
                                let new_rel = self.add_scaled_index(rel, iv.reg, stride);
                                Ok(Place::IdxTemp { slot, base, rel: Some(new_rel), ty: *elem, swiz: None })
                            }
                        }
                        Type::Mat(s, _, c) => {
                            if let Some(k) = idx_const {
                                Ok(Place::IdxTemp { slot, base: base.wrapping_add(k as u32), rel, ty: Type::vec(s, c), swiz: None })
                            } else {
                                let iv = self.lower_as(index, &Type::Scalar(Scalar::Uint), &e.span)?;
                                let new_rel = self.add_scaled_index(rel, iv.reg, 1);
                                Ok(Place::IdxTemp { slot, base, rel: Some(new_rel), ty: Type::vec(s, c), swiz: None })
                            }
                        }
                        Type::Vec(s, n) => {
                            let Some(k) = idx_const else {
                                return Err(HlslError::diag(&e.span, "non-constant vector index"));
                            };
                            let lane = k.clamp(0, i64::from(n - 1)) as u8;
                            let eff = swiz.map_or(lane, |sw| sw[lane as usize]);
                            Ok(Place::IdxTemp { slot, base, rel, ty: Type::Scalar(s), swiz: Some(vec![eff]) })
                        }
                        _ => Err(HlslError::diag(&e.span, "cannot index this variable")),
                    },
                    Place::Cb { cb_idx, var_idx, vec_base, rel, ty, row_major, .. } => match ty {
                        Type::Array(elem, _) => {
                            let stride_vecs = elem.cb_size(&self.env, row_major).div_ceil(16).max(1);
                            if let Some(k) = idx_const {
                                Ok(Place::Cb { cb_idx, var_idx, vec_base: vec_base.wrapping_add((k as u32) * stride_vecs), lane_off: 0, rel, ty: *elem, row_major, swiz: None })
                            } else {
                                let iv = self.lower_as(index, &Type::Scalar(Scalar::Int), &e.span)?;
                                let new_rel = self.add_scaled_index(rel, iv.reg, stride_vecs);
                                Ok(Place::Cb { cb_idx, var_idx, vec_base, lane_off: 0, rel: Some(new_rel), ty: *elem, row_major, swiz: None })
                            }
                        }
                        Type::Mat(s, _, c) if row_major => {
                            if let Some(k) = idx_const {
                                Ok(Place::Cb { cb_idx, var_idx, vec_base: vec_base.wrapping_add(k as u32), lane_off: 0, rel, ty: Type::vec(s, c), row_major, swiz: None })
                            } else {
                                Err(HlslError::diag(&e.span, "dynamic matrix index"))
                            }
                        }
                        _ => Err(HlslError::diag(&e.span, "cannot index cbuffer field directly")),
                    },
                    Place::Icb { base, rel, ty, .. } => match ty {
                        Type::Array(elem, _) => {
                            let stride = elem.reg_slots(&self.env);
                            if let Some(k) = idx_const {
                                Ok(Place::Icb { base: base.wrapping_add((k as u32) * stride), rel, ty: *elem, swiz: None })
                            } else {
                                let iv = self.lower_as(index, &Type::Scalar(Scalar::Int), &e.span)?;
                                let new_rel = self.add_scaled_index(rel, iv.reg, stride);
                                Ok(Place::Icb { base, rel: Some(new_rel), ty: *elem, swiz: None })
                            }
                        }
                        _ => Err(HlslError::diag(&e.span, "cannot index constant buffer value directly")),
                    },
                    Place::Buf { res_idx, elem_reg, byte_off, ty, .. } => match ty {
                        Type::Array(elem, _) => {
                            let Some(k) = idx_const else {
                                return Err(HlslError::unsupported(&e.span, "dynamic indexing of array inside structured buffer"));
                            };
                            Ok(Place::Buf { res_idx, elem_reg, byte_off: byte_off + (k as u32) * elem.tight_bytes(&self.env), ty: *elem, swiz: None })
                        }
                        _ => Err(HlslError::diag(&e.span, "cannot index structured buffer element directly")),
                    },
                    Place::Shared { tgsm, byte_off_const, byte_off_reg, ty, .. } => match ty {
                        Type::Array(elem, _) => {
                            let es = elem.tight_bytes(&self.env);
                            if let Some(k) = idx_const {
                                Ok(Place::Shared { tgsm, byte_off_const: byte_off_const + (k as u32) * es, byte_off_reg, ty: *elem, swiz: None })
                            } else {
                                let iv = self.lower_as(index, &Type::Scalar(Scalar::Uint), &e.span)?;
                                let new_rel = self.add_scaled_index(byte_off_reg, iv.reg, es);
                                Ok(Place::Shared { tgsm, byte_off_const, byte_off_reg: Some(new_rel), ty: *elem, swiz: None })
                            }
                        }
                        _ => Err(HlslError::diag(&e.span, "cannot index groupshared value directly")),
                    },
                    Place::Typed { .. } => Err(HlslError::diag(&e.span, "cannot index typed element directly")),
                }
            }
            _ => Err(HlslError::diag(&e.span, "expression is not an lvalue")),
        }
    }

    fn add_scaled_index(&mut self, prev: Option<u32>, idx_reg: u32, stride: u32) -> u32 {
        let scaled = if stride == 1 {
            idx_reg
        } else {
            let t = self.alloc_temp();
            self.code.emit(op::IMUL, 0, &[Opnd::null(), Opnd::tmp_dst(t, 1), Opnd::tmp_src(idx_reg, [0; 4]), Opnd::imm1(stride)], &[]);
            t
        };
        match prev {
            None => scaled,
            Some(p) => {
                let t = self.alloc_temp();
                self.code.emit(op::IADD, 0, &[Opnd::tmp_dst(t, 1), Opnd::tmp_src(p, [0; 4]), Opnd::tmp_src(scaled, [0; 4])], &[]);
                t
            }
        }
    }

    pub(super) fn shared_byte_addr(&mut self, c: u32, r: Option<u32>) -> u32 {
        match (c, r) {
            (0, Some(reg)) => reg,
            (c, None) => self.imm_u32(c),
            (c, Some(reg)) => {
                let d = self.alloc_temp();
                self.code.emit(op::IADD, 0, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(reg, [0; 4]), Opnd::imm1(c)], &[]);
                d
            }
        }
    }

    fn load_place(&mut self, p: &Place, span: &Span) -> Result<Val, HlslError> {
        match p {
            Place::Temp { reg, ty, swiz } => {
                if let Some(sw) = swiz {
                    let d = self.alloc_temp();
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, mask_for(sw.len() as u8)), Opnd::tmp_src(*reg, swiz_from_slice(sw))], &[]);
                    Ok(Val::new(d, ty.clone()))
                } else {
                    Ok(Val::new(*reg, ty.clone()))
                }
            }
            Place::IdxTemp { slot, base, rel, ty, swiz } => {
                let rel_opt = rel.map(|r| (r, 0u8));
                let slots = ty.reg_slots(&self.env);
                let dst = self.alloc_temps(slots);
                if let Some(sw) = swiz {
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst, mask_for(sw.len() as u8)), Opnd::xtemp_swiz(*slot, *base, swiz_from_slice(sw), rel_opt)], &[]);
                } else {
                    for i in 0..slots {
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst + i, 15), Opnd::xtemp_swiz(*slot, base + i, SWIZ_XYZW, rel_opt)], &[]);
                    }
                }
                Ok(Val::new(dst, ty.clone()))
            }
            Place::Cb { cb_idx, var_idx, vec_base, lane_off, rel, ty, row_major, swiz } => {
                self.cbs[*cb_idx].used = true;
                self.cbs[*cb_idx].vars[*var_idx].used = true;
                if rel.is_some() {
                    self.cbs[*cb_idx].dynamic = true;
                }
                let slot = self.cbs[*cb_idx].slot;
                let rel_opt = rel.map(|r| (r, 0u8));
                let dst = self.alloc_temps(ty.reg_slots(&self.env));
                if let Some(sw) = swiz {
                    let mut adj = [0u8; 4];
                    for (i, &l) in sw.iter().enumerate() {
                        adj[i] = lane_off + l;
                    }
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst, mask_for(sw.len() as u8)), Opnd::cb_swiz(slot, *vec_base, adj, rel_opt, Mod::None)], &[]);
                } else {
                    self.load_cb_into(slot, *vec_base, *lane_off, rel_opt, ty, *row_major, dst);
                }
                Ok(Val::new(dst, ty.clone()))
            }
            Place::Icb { base, rel, ty, swiz } => {
                let rel_opt = rel.map(|r| (r, 0u8));
                let slots = ty.reg_slots(&self.env);
                let dst = self.alloc_temps(slots);
                if let Some(sw) = swiz {
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst, mask_for(sw.len() as u8)), Opnd::icb_swiz(*base, swiz_from_slice(sw), rel_opt)], &[]);
                } else {
                    for i in 0..slots {
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst + i, 15), Opnd::icb_swiz(base + i, SWIZ_XYZW, rel_opt)], &[]);
                    }
                }
                Ok(Val::new(dst, ty.clone()))
            }
            Place::Buf { res_idx, elem_reg, byte_off, ty, swiz, .. } => {
                self.resources[*res_idx].used = true;
                let slot = self.resources[*res_idx].slot;
                let rf = if self.resources[*res_idx].kind.is_uav() { REG_UAV } else { REG_RESOURCE };
                if let Some(sw) = swiz {
                    let d = self.alloc_temp();
                    let s = ty.scalar().unwrap();
                    for (i, &lane) in sw.iter().enumerate() {
                        let tmp = self.alloc_temp();
                        let off_r = self.imm_u32(byte_off + u32::from(lane) * 4);
                        self.code.emit(op::LD_STRUCTURED, 0, &[Opnd::tmp_dst(tmp, 1), Opnd::tmp_src(*elem_reg, [0; 4]), Opnd::tmp_src(off_r, [0; 4]), Opnd::reg_swiz(rf, slot, SWIZ_XYZW, Mod::None)], &[]);
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 1 << i), Opnd::tmp_src(tmp, [0; 4])], &[]);
                    }
                    Ok(Val::new(d, Type::vec(s, sw.len() as u8)))
                } else {
                    self.load_structured_val(rf, slot, *elem_reg, *byte_off, ty)
                }
            }
            Place::Typed { res_idx, coord_reg, ty, swiz } => {
                self.resources[*res_idx].used = true;
                let slot = self.resources[*res_idx].slot;
                let kind = self.resources[*res_idx].kind.clone();
                let (rf, opc, c_swiz) = match kind {
                    ResKind::Buffer { .. } => (REG_RESOURCE, op::LD, SWIZ_XYZW),
                    ResKind::Texture2D { .. } => (REG_RESOURCE, op::LD, SWIZ_XYZW),
                    ResKind::Texture2DArray { .. } => (REG_RESOURCE, op::LD, SWIZ_XYZW),
                    _ => (REG_UAV, op::LD_UAV_TYPED, SWIZ_XYZW),
                };
                let full_coord = if matches!(kind, ResKind::Texture2D { .. } | ResKind::Texture2DArray { .. }) {
                    let c = self.alloc_temp();
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(c, 7), Opnd::tmp_src(*coord_reg, SWIZ_XYZW)], &[]);
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(c, 8), Opnd::imm1(0)], &[]);
                    c
                } else {
                    *coord_reg
                };
                let raw = self.alloc_temp();
                self.code.emit(opc, 0, &[Opnd::tmp_dst(raw, 15), Opnd::tmp_src(full_coord, c_swiz), Opnd::reg_swiz(rf, slot, SWIZ_XYZW, Mod::None)], &[]);
                if let Some(sw) = swiz {
                    let d = self.alloc_temp();
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, mask_for(sw.len() as u8)), Opnd::tmp_src(raw, swiz_from_slice(sw))], &[]);
                    Ok(Val::new(d, ty.clone()))
                } else {
                    Ok(Val::new(raw, ty.clone()))
                }
            }
            Place::Shared { tgsm, byte_off_const, byte_off_reg, ty, swiz, .. } => {
                if let Some(sw) = swiz {
                    let d = self.alloc_temp();
                    for (i, &lane) in sw.iter().enumerate() {
                        let off_r = self.shared_byte_addr(byte_off_const + u32::from(lane) * 4, *byte_off_reg);
                        let tmp = self.alloc_temp();
                        self.code.emit(op::LD_RAW, 0, &[Opnd::tmp_dst(tmp, 1), Opnd::tmp_src(off_r, [0; 4]), Opnd::reg_swiz(REG_TGSM, *tgsm, SWIZ_XYZW, Mod::None)], &[]);
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 1 << i), Opnd::tmp_src(tmp, [0; 4])], &[]);
                    }
                    Ok(Val::new(d, ty.clone()))
                } else {
                    let dst = self.alloc_temps(ty.reg_slots(&self.env));
                    let mut leaves = Vec::new();
                    ty.flatten_tight(&self.env, 0, 0, &mut leaves);
                    for (off, ro, n) in leaves {
                        let addr = self.shared_byte_addr(byte_off_const + off, *byte_off_reg);
                        self.code.emit(op::LD_RAW, 0, &[Opnd::tmp_dst(dst + ro, mask_for(n)), Opnd::tmp_src(addr, [0; 4]), Opnd::reg_swiz(REG_TGSM, *tgsm, SWIZ_XYZW, Mod::None)], &[]);
                    }
                    Ok(Val::new(dst, ty.clone()))
                }
            }
            Place::Resource(_) => Err(HlslError::diag(span, "resource cannot be used as a value")),
        }
    }

    fn load_cb_into(&mut self, slot: u32, vec_base: u32, lane_off: u8, rel: Option<(u32, u8)>, ty: &Type, row_major: bool, dst: u32) {
        match ty {
            Type::Scalar(_) => {
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst, 1), Opnd::cb_swiz(slot, vec_base, swiz_splat(lane_off), rel, Mod::None)], &[]);
            }
            Type::Vec(_, n) => {
                let mut sw = [0u8; 4];
                for i in 0..usize::from(*n) {
                    sw[i] = lane_off + i as u8;
                }
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst, mask_for(*n)), Opnd::cb_swiz(slot, vec_base, sw, rel, Mod::None)], &[]);
            }
            Type::Mat(_, r, c) => {
                if row_major {
                    for ri in 0..u32::from(*r) {
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst + ri, mask_for(*c)), Opnd::cb_swiz(slot, vec_base + ri, SWIZ_XYZW, rel, Mod::None)], &[]);
                    }
                } else {
                    for ci in 0..*c {
                        for ri in 0..*r {
                            self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst + u32::from(ri), 1 << ci), Opnd::cb_swiz(slot, vec_base + u32::from(ci), swiz_splat(ri), rel, Mod::None)], &[]);
                        }
                    }
                }
            }
            Type::Array(e, n) => {
                let sv = e.cb_size(&self.env, row_major).div_ceil(16).max(1);
                let er = e.reg_slots(&self.env);
                for i in 0..*n {
                    self.load_cb_into(slot, vec_base + i * sv, 0, rel, e, row_major, dst + i * er);
                }
            }
            Type::Struct(id) => {
                let fields = self.env.structs[*id].fields.clone();
                let mut off = 0u32;
                for f in fields {
                    let rm = f.row_major.unwrap_or(row_major);
                    off = align_cb(off, &f.ty, &self.env, rm);
                    self.load_cb_into(slot, vec_base + off / 16, ((off % 16) / 4) as u8, rel, &f.ty, rm, dst + f.reg_offset);
                    off += f.ty.cb_size(&self.env, rm);
                }
            }
            _ => {}
        }
    }

    pub(super) fn load_structured_val(&mut self, rf: u32, slot: u32, elem_reg: u32, base_off: u32, ty: &Type) -> Result<Val, HlslError> {
        let dst = self.alloc_temps(ty.reg_slots(&self.env));
        let mut leaves = Vec::new();
        ty.flatten_tight(&self.env, base_off, 0, &mut leaves);
        for (off, ro, n) in leaves {
            let off_r = self.imm_u32(off);
            self.code.emit(op::LD_STRUCTURED, 0, &[Opnd::tmp_dst(dst + ro, mask_for(n)), Opnd::tmp_src(elem_reg, [0; 4]), Opnd::tmp_src(off_r, [0; 4]), Opnd::reg_swiz(rf, slot, SWIZ_XYZW, Mod::None)], &[]);
        }
        Ok(Val::new(dst, ty.clone()))
    }

    pub(super) fn store_structured_val(&mut self, slot: u32, elem_reg: u32, base_off: u32, val: Val, _span: &Span) -> Result<(), HlslError> {
        let mut leaves = Vec::new();
        val.ty.flatten_tight(&self.env, base_off, 0, &mut leaves);
        for (off, ro, n) in leaves {
            let off_r = self.imm_u32(off);
            self.code.emit(op::STORE_STRUCTURED, 0, &[Opnd::reg_mask(REG_UAV, slot, mask_for(n)), Opnd::tmp_src(elem_reg, [0; 4]), Opnd::tmp_src(off_r, [0; 4]), Opnd::tmp_src(val.reg + ro, SWIZ_XYZW)], &[]);
        }
        Ok(())
    }

    pub(super) fn store_place(&mut self, p: &Place, val: Val, span: &Span) -> Result<(), HlslError> {
        let pty = p.ty(&self.resources);
        let cv = self.convert_val(val, &pty, span)?;
        match p {
            Place::Temp { reg, swiz, .. } => {
                if let Some(sw) = swiz {
                    check_write_swizzle(sw, span)?;
                    for (i, &dst_lane) in sw.iter().enumerate() {
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(*reg, 1 << dst_lane), Opnd::tmp_src(cv.reg, swiz_splat(i as u8))], &[]);
                    }
                } else {
                    self.copy_temps(*reg, cv.reg, pty.reg_slots(&self.env));
                }
                Ok(())
            }
            Place::IdxTemp { slot, base, rel, swiz, .. } => {
                let rel_opt = rel.map(|r| (r, 0u8));
                if let Some(sw) = swiz {
                    check_write_swizzle(sw, span)?;
                    for (i, &dst_lane) in sw.iter().enumerate() {
                        self.code.emit(op::MOV, 0, &[Opnd::xtemp_dst(*slot, *base, 1 << dst_lane, rel_opt), Opnd::tmp_src(cv.reg, swiz_splat(i as u8))], &[]);
                    }
                } else {
                    for i in 0..pty.reg_slots(&self.env) {
                        self.code.emit(op::MOV, 0, &[Opnd::xtemp_dst(*slot, base + i, 15, rel_opt), Opnd::tmp_src(cv.reg + i, SWIZ_XYZW)], &[]);
                    }
                }
                Ok(())
            }
            Place::Buf { res_idx, elem_reg, byte_off, swiz, .. } => {
                if !self.resources[*res_idx].kind.is_uav() {
                    return Err(HlslError::diag(span, "cannot assign to read-only StructuredBuffer"));
                }
                self.resources[*res_idx].used = true;
                let slot = self.resources[*res_idx].slot;
                if let Some(sw) = swiz {
                    check_write_swizzle(sw, span)?;
                    for (i, &dst_lane) in sw.iter().enumerate() {
                        let off_r = self.imm_u32(byte_off + u32::from(dst_lane) * 4);
                        self.code.emit(op::STORE_STRUCTURED, 0, &[Opnd::reg_mask(REG_UAV, slot, 1), Opnd::tmp_src(*elem_reg, [0; 4]), Opnd::tmp_src(off_r, [0; 4]), Opnd::tmp_src(cv.reg, swiz_splat(i as u8))], &[]);
                    }
                    Ok(())
                } else {
                    self.store_structured_val(slot, *elem_reg, *byte_off, cv, span)
                }
            }
            Place::Typed { res_idx, coord_reg, swiz, .. } => {
                if !self.resources[*res_idx].kind.is_uav() {
                    return Err(HlslError::diag(span, "cannot assign to read-only texture/buffer"));
                }
                self.resources[*res_idx].used = true;
                let slot = self.resources[*res_idx].slot;
                let out_reg = self.alloc_temp();
                if let Some(sw) = swiz {
                    check_write_swizzle(sw, span)?;
                    self.code.emit(op::LD_UAV_TYPED, 0, &[Opnd::tmp_dst(out_reg, 15), Opnd::tmp_src(*coord_reg, SWIZ_XYZW), Opnd::reg_swiz(REG_UAV, slot, SWIZ_XYZW, Mod::None)], &[]);
                    for (i, &dst_lane) in sw.iter().enumerate() {
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(out_reg, 1 << dst_lane), Opnd::tmp_src(cv.reg, swiz_splat(i as u8))], &[]);
                    }
                } else {
                    let n = pty.lanes().unwrap_or(4);
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(out_reg, 15), Opnd::imm1(0)], &[]);
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(out_reg, mask_for(n)), Opnd::tmp_src(cv.reg, SWIZ_XYZW)], &[]);
                }
                self.code.emit(op::STORE_UAV_TYPED, 0, &[Opnd::reg_mask(REG_UAV, slot, 15), Opnd::tmp_src(*coord_reg, SWIZ_XYZW), Opnd::tmp_src(out_reg, SWIZ_XYZW)], &[]);
                Ok(())
            }
            Place::Shared { tgsm, byte_off_const, byte_off_reg, swiz, .. } => {
                if let Some(sw) = swiz {
                    check_write_swizzle(sw, span)?;
                    for (i, &dst_lane) in sw.iter().enumerate() {
                        let addr = self.shared_byte_addr(byte_off_const + u32::from(dst_lane) * 4, *byte_off_reg);
                        self.code.emit(op::STORE_RAW, 0, &[Opnd::reg_mask(REG_TGSM, *tgsm, 1), Opnd::tmp_src(addr, [0; 4]), Opnd::tmp_src(cv.reg, swiz_splat(i as u8))], &[]);
                    }
                } else {
                    let mut leaves = Vec::new();
                    cv.ty.flatten_tight(&self.env, 0, 0, &mut leaves);
                    for (off, ro, n) in leaves {
                        let addr = self.shared_byte_addr(byte_off_const + off, *byte_off_reg);
                        self.code.emit(op::STORE_RAW, 0, &[Opnd::reg_mask(REG_TGSM, *tgsm, mask_for(n)), Opnd::tmp_src(addr, [0; 4]), Opnd::tmp_src(cv.reg + ro, SWIZ_XYZW)], &[]);
                    }
                }
                Ok(())
            }
            Place::Cb { .. } | Place::Icb { .. } => Err(HlslError::diag(span, "cannot assign to constant buffer or static const")),
            Place::Resource(_) => Err(HlslError::diag(span, "cannot assign to resource")),
        }
    }

    fn lower_unary(&mut self, uop: UnOp, sub: &Expr, span: &Span) -> Result<Val, HlslError> {
        if matches!(uop, UnOp::PreInc | UnOp::PreDec | UnOp::PostInc | UnOp::PostDec) {
            let p = self.lower_place(sub)?;
            let old = self.load_place(&p, span)?;
            let old_copy = self.alloc_temp();
            let slots = old.ty.reg_slots(&self.env);
            if slots != 1 {
                return Err(HlslError::diag(span, "++/-- requires scalar or vector operand"));
            }
            self.copy_temps(old_copy, old.reg, 1);
            let s = old.ty.scalar().unwrap();
            let one = Val::new(if s == Scalar::Float { self.imm_f32(1.0) } else { self.imm_u32(1) }, Type::Scalar(s));
            let bop = if matches!(uop, UnOp::PreInc | UnOp::PostInc) { BinOp::Add } else { BinOp::Sub };
            let next = self.lower_bin_vals(bop, old.clone(), one, span)?;
            self.store_place(&p, next.clone(), span)?;
            return Ok(if matches!(uop, UnOp::PreInc | UnOp::PreDec) { next } else { Val::new(old_copy, old.ty) });
        }
        let v = self.lower_expr(sub)?;
        if uop == UnOp::Plus {
            return Ok(v);
        }
        let (s, n) = match v.ty {
            Type::Scalar(s) => (s, 1),
            Type::Vec(s, n) => (s, n),
            Type::Mat(s, r, c) if uop == UnOp::Neg => {
                let dst = self.alloc_temps(u32::from(r));
                for i in 0..u32::from(r) {
                    let row = self.negate_reg(v.reg + i, s, c);
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst + i, mask_for(c)), Opnd::tmp_src(row, SWIZ_XYZW)], &[]);
                }
                return Ok(Val::new(dst, v.ty));
            }
            _ => return Err(HlslError::diag(span, "invalid unary operand")),
        };
        let d = match uop {
            UnOp::Neg => self.negate_reg(v.reg, s, n),
            UnOp::Not => {
                let out = self.alloc_temp();
                let opc = if s == Scalar::Float { op::EQ } else { op::IEQ };
                self.code.emit(opc, 0, &[Opnd::tmp_dst(out, mask_for(n)), Opnd::tmp_src(v.reg, SWIZ_XYZW), Opnd::imm1(0)], &[]);
                return Ok(Val::new(out, Type::vec(Scalar::Bool, n)));
            }
            UnOp::BitNot if s.is_int() => {
                let out = self.alloc_temp();
                self.code.emit(op::NOT, 0, &[Opnd::tmp_dst(out, mask_for(n)), Opnd::tmp_src(v.reg, SWIZ_XYZW)], &[]);
                out
            }
            _ => return Err(HlslError::diag(span, "invalid unary operand type")),
        };
        Ok(Val::new(d, v.ty))
    }

    fn negate_reg(&mut self, src: u32, s: Scalar, n: u8) -> u32 {
        let d = self.alloc_temp();
        if s == Scalar::Float {
            self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_mod(src, SWIZ_XYZW, Mod::Neg)], &[]);
        } else {
            self.code.emit(op::INEG, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(src, SWIZ_XYZW)], &[]);
        }
        d
    }

    pub(super) fn lower_bin_vals(&mut self, bop: BinOp, a: Val, b: Val, span: &Span) -> Result<Val, HlslError> {
        // Matrix component-wise ops (including matrix * scalar)
        if matches!(&a.ty, Type::Mat(..)) || matches!(&b.ty, Type::Mat(..)) {
            let (Some(sa), Some(sb)) = (a.ty.scalar(), b.ty.scalar()) else {
                return Err(HlslError::diag(span, "invalid matrix binary operation"));
            };
            let s = TypeEnv::promote_scalar(sa, sb);
            let (r, c) = match (&a.ty, &b.ty) {
                (Type::Mat(_, r, c), Type::Mat(_, r2, c2)) if r == r2 && c == c2 => (*r, *c),
                (Type::Mat(_, r, c), Type::Scalar(_)) | (Type::Scalar(_), Type::Mat(_, r, c)) => (*r, *c),
                _ => return Err(HlslError::diag(span, "incompatible matrix dimensions")),
            };
            let mty = Type::Mat(s, r, c);
            let am = self.convert_val(a, &mty, span)?;
            let bm = self.convert_val(b, &mty, span)?;
            let dst = self.alloc_temps(u32::from(r));
            let mut out_s = s;
            for i in 0..u32::from(r) {
                let rv = self.lower_bin_sv(bop, am.reg + i, bm.reg + i, s, c, span)?;
                out_s = rv.ty.scalar().unwrap();
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst + i, mask_for(c)), Opnd::tmp_src(rv.reg, SWIZ_XYZW)], &[]);
            }
            return Ok(Val::new(dst, Type::Mat(out_s, r, c)));
        }
        let (Some(sa), Some(sb)) = (a.ty.scalar(), b.ty.scalar()) else {
            return Err(HlslError::diag(span, "binary operator requires numeric operands"));
        };
        let (Some(na), Some(nb)) = (a.ty.lanes(), b.ty.lanes()) else {
            return Err(HlslError::diag(span, "binary operator requires scalar or vector operands"));
        };
        if na != nb && na != 1 && nb != 1 {
            return Err(HlslError::diag(span, format!("vector width mismatch ({na} vs {nb})")));
        }
        let n = na.max(nb);
        if matches!(bop, BinOp::LogAnd | BinOp::LogOr) {
            let bty = Type::vec(Scalar::Bool, n);
            let ba = self.convert_val(a, &bty, span)?;
            let bb = self.convert_val(b, &bty, span)?;
            let d = self.alloc_temp();
            let opc = if bop == BinOp::LogAnd { op::AND } else { op::OR };
            self.code.emit(opc, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(ba.reg, SWIZ_XYZW), Opnd::tmp_src(bb.reg, SWIZ_XYZW)], &[]);
            return Ok(Val::new(d, bty));
        }
        let s = if matches!(bop, BinOp::Shl | BinOp::Shr) { sa } else { TypeEnv::promote_scalar(sa, sb) };
        let va = self.convert_val(a, &Type::vec(s, n), span)?;
        let vb = self.convert_val(b, &Type::vec(if matches!(bop, BinOp::Shl | BinOp::Shr) { Scalar::Uint } else { s }, n), span)?;
        self.lower_bin_sv(bop, va.reg, vb.reg, s, n, span)
    }

    fn lower_bin_sv(&mut self, bop: BinOp, a: u32, b: u32, s: Scalar, n: u8, span: &Span) -> Result<Val, HlslError> {
        let m = mask_for(n);
        let d = self.alloc_temp();
        match (bop, s) {
            (BinOp::Add, Scalar::Float) => self.code.emit(op::ADD, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Add, _) => self.code.emit(op::IADD, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Sub, Scalar::Float) => self.code.emit(op::ADD, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_mod(b, SWIZ_XYZW, Mod::Neg)], &[]),
            (BinOp::Sub, _) => {
                let nb = self.negate_reg(b, s, n);
                self.code.emit(op::IADD, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(nb, SWIZ_XYZW)], &[]);
            }
            (BinOp::Mul, Scalar::Float) => self.code.emit(op::MUL, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Mul, _) => {
                let opc = if s == Scalar::Int { op::IMUL } else { op::UMUL };
                self.code.emit(opc, 0, &[Opnd::null(), Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]);
            }
            (BinOp::Div, Scalar::Float) => self.code.emit(op::DIV, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Div, Scalar::Uint | Scalar::Bool) => self.code.emit(op::UDIV, 0, &[Opnd::tmp_dst(d, m), Opnd::null(), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Div, Scalar::Int) => {
                let r = self.signed_div_rem(a, b, n, false);
                return Ok(Val::new(r, Type::vec(Scalar::Int, n)));
            }
            (BinOp::Rem, Scalar::Float) => {
                let q = self.alloc_temp();
                let tq = self.alloc_temp();
                let prod = self.alloc_temp();
                self.code.emit(op::DIV, 0, &[Opnd::tmp_dst(q, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]);
                self.code.emit(op::ROUND_Z, 0, &[Opnd::tmp_dst(tq, m), Opnd::tmp_src(q, SWIZ_XYZW)], &[]);
                self.code.emit(op::MUL, 0, &[Opnd::tmp_dst(prod, m), Opnd::tmp_src(tq, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]);
                self.code.emit(op::ADD, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_mod(prod, SWIZ_XYZW, Mod::Neg)], &[]);
            }
            (BinOp::Rem, Scalar::Uint | Scalar::Bool) => self.code.emit(op::UDIV, 0, &[Opnd::null(), Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Rem, Scalar::Int) => {
                let r = self.signed_div_rem(a, b, n, true);
                return Ok(Val::new(r, Type::vec(Scalar::Int, n)));
            }
            (BinOp::BitAnd, s) if s.is_int() => self.code.emit(op::AND, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::BitOr, s) if s.is_int() => self.code.emit(op::OR, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::BitXor, s) if s.is_int() => self.code.emit(op::XOR, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Shl, s) if s.is_int() => self.code.emit(op::ISHL, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Shr, Scalar::Int) => self.code.emit(op::ISHR, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Shr, Scalar::Uint | Scalar::Bool) => self.code.emit(op::USHR, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            (BinOp::Eq, Scalar::Float) => { self.code.emit(op::EQ, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]); return Ok(Val::new(d, Type::vec(Scalar::Bool, n))); }
            (BinOp::Eq, _) => { self.code.emit(op::IEQ, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]); return Ok(Val::new(d, Type::vec(Scalar::Bool, n))); }
            (BinOp::Ne, Scalar::Float) => { self.code.emit(op::NE, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]); return Ok(Val::new(d, Type::vec(Scalar::Bool, n))); }
            (BinOp::Ne, _) => { self.code.emit(op::INE, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]); return Ok(Val::new(d, Type::vec(Scalar::Bool, n))); }
            (BinOp::Lt, _) => {
                let opc = match s { Scalar::Float => op::LT, Scalar::Int => op::ILT, _ => op::ULT };
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]);
                return Ok(Val::new(d, Type::vec(Scalar::Bool, n)));
            }
            (BinOp::Gt, _) => {
                let opc = match s { Scalar::Float => op::LT, Scalar::Int => op::ILT, _ => op::ULT };
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(b, SWIZ_XYZW), Opnd::tmp_src(a, SWIZ_XYZW)], &[]);
                return Ok(Val::new(d, Type::vec(Scalar::Bool, n)));
            }
            (BinOp::Ge, _) => {
                let opc = match s { Scalar::Float => op::GE, Scalar::Int => op::IGE, _ => op::UGE };
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]);
                return Ok(Val::new(d, Type::vec(Scalar::Bool, n)));
            }
            (BinOp::Le, _) => {
                let opc = match s { Scalar::Float => op::GE, Scalar::Int => op::IGE, _ => op::UGE };
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(b, SWIZ_XYZW), Opnd::tmp_src(a, SWIZ_XYZW)], &[]);
                return Ok(Val::new(d, Type::vec(Scalar::Bool, n)));
            }
            _ => return Err(HlslError::diag(span, "operator not valid for operand types")),
        }
        Ok(Val::new(d, Type::vec(s, n)))
    }

    fn signed_div_rem(&mut self, a: u32, b: u32, n: u8, rem: bool) -> u32 {
        let m = mask_for(n);
        let sa = self.alloc_temp();
        let sb = self.alloc_temp();
        self.code.emit(op::ILT, 0, &[Opnd::tmp_dst(sa, m), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::imm1(0)], &[]);
        self.code.emit(op::ILT, 0, &[Opnd::tmp_dst(sb, m), Opnd::tmp_src(b, SWIZ_XYZW), Opnd::imm1(0)], &[]);
        let na = self.negate_reg(a, Scalar::Int, n);
        let nb = self.negate_reg(b, Scalar::Int, n);
        let ua = self.alloc_temp();
        let ub = self.alloc_temp();
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(ua, m), Opnd::tmp_src(sa, SWIZ_XYZW), Opnd::tmp_src(na, SWIZ_XYZW), Opnd::tmp_src(a, SWIZ_XYZW)], &[]);
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(ub, m), Opnd::tmp_src(sb, SWIZ_XYZW), Opnd::tmp_src(nb, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]);
        let q = self.alloc_temp();
        if rem {
            self.code.emit(op::UDIV, 0, &[Opnd::null(), Opnd::tmp_dst(q, m), Opnd::tmp_src(ua, SWIZ_XYZW), Opnd::tmp_src(ub, SWIZ_XYZW)], &[]);
            let nq = self.negate_reg(q, Scalar::Int, n);
            let d = self.alloc_temp();
            self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(sa, SWIZ_XYZW), Opnd::tmp_src(nq, SWIZ_XYZW), Opnd::tmp_src(q, SWIZ_XYZW)], &[]);
            d
        } else {
            self.code.emit(op::UDIV, 0, &[Opnd::tmp_dst(q, m), Opnd::null(), Opnd::tmp_src(ua, SWIZ_XYZW), Opnd::tmp_src(ub, SWIZ_XYZW)], &[]);
            let neg_sign = self.alloc_temp();
            self.code.emit(op::XOR, 0, &[Opnd::tmp_dst(neg_sign, m), Opnd::tmp_src(sa, SWIZ_XYZW), Opnd::tmp_src(sb, SWIZ_XYZW)], &[]);
            let nq = self.negate_reg(q, Scalar::Int, n);
            let d = self.alloc_temp();
            self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(neg_sign, SWIZ_XYZW), Opnd::tmp_src(nq, SWIZ_XYZW), Opnd::tmp_src(q, SWIZ_XYZW)], &[]);
            d
        }
    }

    fn lower_assign(&mut self, aop: AssignOp, lhs: &Expr, rhs: &Expr, span: &Span) -> Result<Val, HlslError> {
        let p = self.lower_place(lhs)?;
        let rv = self.lower_expr(rhs)?;
        let final_v = if aop == AssignOp::Set {
            rv
        } else {
            let cur = self.load_place(&p, span)?;
            let bop = match aop {
                AssignOp::Add => BinOp::Add,
                AssignOp::Sub => BinOp::Sub,
                AssignOp::Mul => BinOp::Mul,
                AssignOp::Div => BinOp::Div,
                AssignOp::Rem => BinOp::Rem,
                AssignOp::BitAnd => BinOp::BitAnd,
                AssignOp::BitOr => BinOp::BitOr,
                AssignOp::BitXor => BinOp::BitXor,
                AssignOp::Shl => BinOp::Shl,
                AssignOp::Shr => BinOp::Shr,
                AssignOp::Set => unreachable!(),
            };
            self.lower_bin_vals(bop, cur, rv, span)?
        };
        let pty = p.ty(&self.resources);
        let cv = self.convert_val(final_v, &pty, span)?;
        self.store_place(&p, cv.clone(), span)?;
        Ok(cv)
    }

    fn lower_ternary(&mut self, c: &Expr, t: &Expr, f: &Expr, span: &Span) -> Result<Val, HlslError> {
        let cv = self.lower_expr(c)?;
        let tv = self.lower_expr(t)?;
        let fv = self.lower_expr(f)?;
        if tv.ty == fv.ty && !tv.ty.is_numeric() {
            let cond_r = self.convert_val(cv, &Type::Scalar(Scalar::Bool), span)?.reg;
            let slots = tv.ty.reg_slots(&self.env);
            let d = self.alloc_temps(slots);
            self.code.emit(op::IF, op::TEST_NZ, &[Opnd::tmp_sel1(cond_r, 0)], &[]);
            self.copy_temps(d, tv.reg, slots);
            self.code.emit(op::ELSE, 0, &[], &[]);
            self.copy_temps(d, fv.reg, slots);
            self.code.emit(op::ENDIF, 0, &[], &[]);
            return Ok(Val::new(d, tv.ty));
        }
        let (Some(st), Some(sf)) = (tv.ty.scalar(), fv.ty.scalar()) else {
            return Err(HlslError::diag(span, "incompatible ternary branch types"));
        };
        let s = TypeEnv::promote_scalar(st, sf);
        let nc = cv.ty.lanes().unwrap_or(1);
        let nt = tv.ty.lanes().unwrap_or(1);
        let nf = fv.ty.lanes().unwrap_or(1);
        let n = nc.max(nt).max(nf);
        let ty = Type::vec(s, n);
        let bc = self.convert_val(cv, &Type::vec(Scalar::Bool, n), span)?;
        let bt = self.convert_val(tv, &ty, span)?;
        let bf = self.convert_val(fv, &ty, span)?;
        let d = self.alloc_temp();
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(bc.reg, SWIZ_XYZW), Opnd::tmp_src(bt.reg, SWIZ_XYZW), Opnd::tmp_src(bf.reg, SWIZ_XYZW)], &[]);
        Ok(Val::new(d, ty))
    }

    pub(super) fn lower_as(&mut self, e: &Expr, dst: &Type, span: &Span) -> Result<Val, HlslError> {
        let v = self.lower_expr(e)?;
        self.convert_val(v, dst, span)
    }

    pub(super) fn convert_val(&mut self, v: Val, dst: &Type, span: &Span) -> Result<Val, HlslError> {
        if v.ty == *dst {
            return Ok(v);
        }
        match (&v.ty, dst) {
            (Type::Scalar(ss), Type::Scalar(ds)) => {
                let d = self.convert_scalar_reg(v.reg, *ss, *ds, 1);
                Ok(Val::new(d, dst.clone()))
            }
            (Type::Scalar(ss), Type::Vec(ds, n)) => {
                let splat = self.alloc_temp();
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(splat, mask_for(*n)), Opnd::tmp_src(v.reg, [0; 4])], &[]);
                let d = self.convert_scalar_reg(splat, *ss, *ds, *n);
                Ok(Val::new(d, dst.clone()))
            }
            (Type::Vec(ss, ns), Type::Vec(ds, nd)) if ns >= nd => {
                let d = self.convert_scalar_reg(v.reg, *ss, *ds, *nd);
                Ok(Val::new(d, dst.clone()))
            }
            (Type::Vec(ss, _), Type::Scalar(ds)) => {
                let d = self.convert_scalar_reg(v.reg, *ss, *ds, 1);
                Ok(Val::new(d, dst.clone()))
            }
            (Type::Scalar(ss), Type::Mat(ds, r, c)) => {
                let row = self.convert_val(Val::new(v.reg, Type::Scalar(*ss)), &Type::vec(*ds, *c), span)?;
                let d = self.alloc_temps(u32::from(*r));
                for i in 0..u32::from(*r) {
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d + i, mask_for(*c)), Opnd::tmp_src(row.reg, SWIZ_XYZW)], &[]);
                }
                Ok(Val::new(d, dst.clone()))
            }
            (Type::Mat(ss, sr, sc), Type::Mat(ds, dr, dc)) if sr >= dr && sc >= dc => {
                let d = self.alloc_temps(u32::from(*dr));
                for i in 0..u32::from(*dr) {
                    let row = self.convert_scalar_reg(v.reg + i, *ss, *ds, *dc);
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d + i, mask_for(*dc)), Opnd::tmp_src(row, SWIZ_XYZW)], &[]);
                }
                Ok(Val::new(d, dst.clone()))
            }
            _ => Err(HlslError::diag(span, format!("cannot convert {:?} to {:?}", v.ty, dst))),
        }
    }

    fn convert_scalar_reg(&mut self, src: u32, ss: Scalar, ds: Scalar, n: u8) -> u32 {
        if ss == ds || matches!((ss, ds), (Scalar::Int, Scalar::Uint) | (Scalar::Uint, Scalar::Int)) {
            return src;
        }
        let m = mask_for(n);
        let d = self.alloc_temp();
        match (ss, ds) {
            (Scalar::Int, Scalar::Float) => self.code.emit(op::ITOF, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(src, SWIZ_XYZW)], &[]),
            (Scalar::Uint, Scalar::Float) => self.code.emit(op::UTOF, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(src, SWIZ_XYZW)], &[]),
            (Scalar::Float, Scalar::Int) => self.code.emit(op::FTOI, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(src, SWIZ_XYZW)], &[]),
            (Scalar::Float, Scalar::Uint) => self.code.emit(op::FTOU, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(src, SWIZ_XYZW)], &[]),
            (Scalar::Bool, Scalar::Int | Scalar::Uint) => self.code.emit(op::AND, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(src, SWIZ_XYZW), Opnd::imm1(1)], &[]),
            (Scalar::Bool, Scalar::Float) => self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(src, SWIZ_XYZW), Opnd::imm1(1.0f32.to_bits()), Opnd::imm1(0)], &[]),
            (Scalar::Float, Scalar::Bool) => self.code.emit(op::NE, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(src, SWIZ_XYZW), Opnd::imm1(0)], &[]),
            (Scalar::Int | Scalar::Uint, Scalar::Bool) => self.code.emit(op::INE, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(src, SWIZ_XYZW), Opnd::imm1(0)], &[]),
            _ => unreachable!(),
        }
        d
    }

    fn lower_constructor(&mut self, ty: &Type, args: &[Expr], span: &Span) -> Result<Val, HlslError> {
        let Some(ds) = ty.scalar() else {
            return Err(HlslError::diag(span, "expected numeric constructor type"));
        };
        if args.len() == 1 {
            let v = self.lower_expr(&args[0])?;
            if matches!(v.ty, Type::Scalar(_)) {
                return self.convert_val(v, ty, span);
            }
            if v.ty.scalar_count(&self.env) == ty.scalar_count(&self.env) && matches!(ty, Type::Vec(..)) && v.ty.is_scalar_or_vec() {
                return self.convert_val(v, ty, span);
            }
        }
        let want = ty.scalar_count(&self.env) as usize;
        let mut scalars: Vec<(u32, u8)> = Vec::with_capacity(want);
        for a in args {
            let v = self.lower_expr(a)?;
            let Some(vs) = v.ty.scalar() else {
                return Err(HlslError::diag(&a.span, "constructor argument must be numeric"));
            };
            match v.ty {
                Type::Scalar(_) => {
                    let r = self.convert_scalar_reg(v.reg, vs, ds, 1);
                    scalars.push((r, 0));
                }
                Type::Vec(_, n) => {
                    let r = self.convert_scalar_reg(v.reg, vs, ds, n);
                    for l in 0..n {
                        scalars.push((r, l));
                    }
                }
                Type::Mat(_, r, c) => {
                    for ri in 0..u32::from(r) {
                        let rr = self.convert_scalar_reg(v.reg + ri, vs, ds, c);
                        for l in 0..c {
                            scalars.push((rr, l));
                        }
                    }
                }
                _ => unreachable!(),
            }
        }
        if scalars.len() != want {
            return Err(HlslError::diag(span, format!("constructor expects {want} scalar(s), got {}", scalars.len())));
        }
        match *ty {
            Type::Scalar(_) => {
                let d = self.alloc_temp();
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(scalars[0].0, swiz_splat(scalars[0].1))], &[]);
                Ok(Val::new(d, ty.clone()))
            }
            Type::Vec(_, n) => {
                let d = self.alloc_temp();
                for i in 0..usize::from(n) {
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 1 << i), Opnd::tmp_src(scalars[i].0, swiz_splat(scalars[i].1))], &[]);
                }
                Ok(Val::new(d, ty.clone()))
            }
            Type::Mat(_, r, c) => {
                let d = self.alloc_temps(u32::from(r));
                let mut k = 0usize;
                for ri in 0..u32::from(r) {
                    for ci in 0..c {
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d + ri, 1 << ci), Opnd::tmp_src(scalars[k].0, swiz_splat(scalars[k].1))], &[]);
                        k += 1;
                    }
                }
                Ok(Val::new(d, ty.clone()))
            }
            _ => unreachable!(),
        }
    }

    fn lower_user_call(&mut self, name: &str, args: &[Expr], span: &Span) -> Result<Val, HlslError> {
        let mut best: Option<usize> = None;
        for (i, f) in self.funcs.iter().enumerate() {
            if f.name != name {
                continue;
            }
            let min_args = f.params.iter().take_while(|p| p.default.is_none()).count();
            if args.len() >= min_args && args.len() <= f.params.len() {
                best = Some(i);
                if args.len() == f.params.len() {
                    break;
                }
            }
        }
        let Some(f_idx) = best else {
            return Err(HlslError::diag(span, format!("unknown function '{name}'")));
        };
        if self.call_stack.contains(&f_idx) {
            return Err(HlslError::unsupported(span, format!("recursive call to '{name}'")));
        }
        let func = self.funcs[f_idx];
        let body = func.body.as_ref().unwrap();
        let mut fn_dyn = HashSet::new();
        collect_dyn_indexed_names(body, &self.const_scalars, &mut fn_dyn);
        let mut bound_params: Vec<(String, Symbol)> = Vec::new();
        let mut writebacks: Vec<(Place, u32, Type, Span)> = Vec::new();
        for (pi, p) in func.params.iter().enumerate() {
            let mut pty = self.resolve_with_dims(&p.ty, &p.dims)?;
            let arg_expr = args.get(pi).or(p.default.as_ref()).unwrap();
            match &pty {
                Type::Resource(ResKind::Stream { elem, .. }) => {
                    if let ExprKind::Ident(vn) = &arg_expr.kind {
                        if let Some(Symbol::Stream { .. }) = self.lookup(vn) {
                            if !p.name.is_empty() {
                                bound_params.push((p.name.clone(), Symbol::Stream { elem: (**elem).clone() }));
                            }
                            continue;
                        }
                    }
                    return Err(HlslError::diag(&arg_expr.span, "expected stream argument"));
                }
                Type::Resource(ResKind::InputPatch { elem, count } | ResKind::OutputPatch { elem, count }) => {
                    pty = Type::Array(elem.clone(), *count);
                }
                Type::Resource(_) => {
                    let pl = self.lower_place(arg_expr)?;
                    let Place::Resource(ri) = pl else {
                        return Err(HlslError::diag(&arg_expr.span, "expected resource argument"));
                    };
                    if !p.name.is_empty() {
                        bound_params.push((p.name.clone(), Symbol::Resource(ri)));
                    }
                    continue;
                }
                _ => {}
            }
            let slots = pty.reg_slots(&self.env);
            let preg = self.alloc_temps(slots);
            self.zero_temps(preg, slots);
            if matches!(p.dir, ParamDir::Out | ParamDir::InOut) {
                let pl = self.lower_place(arg_expr)?;
                if p.dir == ParamDir::InOut {
                    let v = self.load_place(&pl, &arg_expr.span)?;
                    let cv = self.convert_val(v, &pty, &arg_expr.span)?;
                    self.copy_temps(preg, cv.reg, slots);
                }
                writebacks.push((pl, preg, pty.clone(), arg_expr.span.clone()));
            } else {
                let v = self.lower_expr(arg_expr)?;
                let cv = self.convert_val(v, &pty, &arg_expr.span)?;
                self.copy_temps(preg, cv.reg, slots);
            }
            if !p.name.is_empty() {
                if !matches!(p.dir, ParamDir::Out | ParamDir::InOut) && fn_dyn.contains(&p.name) && contains_array(&pty, &self.env) {
                    let xslot = self.alloc_xtemp(slots, &p.span)?;
                    for i in 0..slots {
                        self.code.emit(op::MOV, 0, &[Opnd::xtemp_dst(xslot, i, 15, None), Opnd::tmp_src(preg + i, SWIZ_XYZW)], &[]);
                    }
                    bound_params.push((p.name.clone(), Symbol::IdxLocal { slot: xslot, ty: pty }));
                } else {
                    bound_params.push((p.name.clone(), Symbol::Local { reg: preg, ty: pty }));
                }
            }
        }
        let ret_ty = self.env.resolve(&func.ret)?;
        let ret_reg = if ret_ty != Type::Void {
            let r = self.alloc_temps(ret_ty.reg_slots(&self.env));
            self.zero_temps(r, ret_ty.reg_slots(&self.env));
            r
        } else {
            0
        };
        let (ret_count, ret_in_loop) = count_returns(body, false);
        let wrapped = ret_count > 1 || ret_in_loop || (ret_count == 1 && !matches_last_ret(body));
        let ret_flag = if ret_in_loop { Some(self.imm_u32(0)) } else { None };

        // Functions see only globals (scope 0) plus their own parameters.
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_dyn = std::mem::replace(&mut self.dyn_locals, fn_dyn);
        self.scopes.push(saved_scopes[0].clone());
        self.scopes.push(bound_params.into_iter().collect());
        self.call_stack.push(f_idx);
        let saved_ctrl_len = self.ctrl_stack.len();
        self.call_frames.push(CallFrame {
            ret_ty: ret_ty.clone(),
            ret_reg,
            wrapped,
            ret_flag,
            loop_depth_at_entry: saved_ctrl_len,
        });
        if wrapped {
            self.code.emit(op::LOOP, 0, &[], &[]);
            self.ctrl_stack.push(CtrlKind::CallLoop);
        }
        let mut exited = false;
        for s in body {
            self.lower_stmt(s)?;
            exited = self.last_stmt_exited;
            if exited {
                break;
            }
        }
        if wrapped {
            if !exited {
                self.code.emit(op::BREAK, 0, &[], &[]);
            }
            self.ctrl_stack.pop();
            self.code.emit(op::ENDLOOP, 0, &[], &[]);
        }
        self.call_frames.pop();
        self.call_stack.pop();
        self.dyn_locals = saved_dyn;
        self.scopes = saved_scopes;

        for (pl, preg, pty, sp) in writebacks {
            self.store_place(&pl, Val::new(preg, pty), &sp)?;
        }
        self.last_stmt_exited = false;
        Ok(Val::new(ret_reg, ret_ty))
    }
}

fn bool_bits(b: bool) -> u32 {
    if b { u32::MAX } else { 0 }
}

fn cast_const_bits(from: Scalar, bits: u32, to: Scalar) -> u32 {
    if from == to {
        return bits;
    }
    match (from, to) {
        (Scalar::Int, Scalar::Uint) | (Scalar::Uint, Scalar::Int) => bits,
        (Scalar::Int, Scalar::Float) => ((bits as i32) as f32).to_bits(),
        (Scalar::Uint, Scalar::Float) => (bits as f32).to_bits(),
        (Scalar::Float, Scalar::Int) => (f32::from_bits(bits) as i32) as u32,
        (Scalar::Float, Scalar::Uint) => f32::from_bits(bits) as u32,
        (Scalar::Bool, Scalar::Int | Scalar::Uint) => u32::from(bits != 0),
        (Scalar::Bool, Scalar::Float) => if bits != 0 { 1.0f32.to_bits() } else { 0 },
        (Scalar::Float, Scalar::Bool) => if f32::from_bits(bits) != 0.0 { u32::MAX } else { 0 },
        (Scalar::Int | Scalar::Uint, Scalar::Bool) => if bits != 0 { u32::MAX } else { 0 },
        _ => bits,
    }
}

fn parse_swizzle(name: &str, width: u8, span: &Span) -> Result<Vec<u8>, HlslError> {
    if name.is_empty() || name.len() > 4 {
        return Err(HlslError::diag(span, format!("invalid swizzle '.{name}'")));
    }
    let mut is_xyzw = false;
    let mut is_rgba = false;
    let mut out = Vec::with_capacity(name.len());
    for b in name.bytes() {
        let lane = match b {
            b'x' => { is_xyzw = true; 0 }
            b'y' => { is_xyzw = true; 1 }
            b'z' => { is_xyzw = true; 2 }
            b'w' => { is_xyzw = true; 3 }
            b'r' => { is_rgba = true; 0 }
            b'g' => { is_rgba = true; 1 }
            b'b' => { is_rgba = true; 2 }
            b'a' => { is_rgba = true; 3 }
            _ => return Err(HlslError::diag(span, format!("invalid swizzle component in '.{name}'"))),
        };
        if lane >= width {
            return Err(HlslError::diag(span, format!("swizzle '.{name}' out of range for width {width}")));
        }
        out.push(lane);
    }
    if is_xyzw && is_rgba {
        return Err(HlslError::diag(span, format!("cannot mix xyzw and rgba in swizzle '.{name}'")));
    }
    Ok(out)
}

fn check_write_swizzle(sw: &[u8], span: &Span) -> Result<(), HlslError> {
    let mut seen = 0u8;
    for &l in sw {
        if seen & (1 << l) != 0 {
            return Err(HlslError::diag(span, "duplicate component in write mask"));
        }
        seen |= 1 << l;
    }
    Ok(())
}

fn struct_tight_field_offset(env: &TypeEnv, id: usize, name: &str) -> u32 {
    let mut off = 0u32;
    for f in &env.structs[id].fields {
        if f.name == name {
            return off;
        }
        off += f.ty.tight_bytes(env);
    }
    0
}

fn matches_last_ret(stmts: &[Stmt]) -> bool {
    matches!(stmts.last(), Some(Stmt::Return(..)))
}

fn count_returns(stmts: &[Stmt], in_loop: bool) -> (usize, bool) {
    let mut count = 0usize;
    let mut any_loop = false;
    for s in stmts {
        match s {
            Stmt::Return(..) => {
                count += 1;
                any_loop |= in_loop;
            }
            Stmt::Block(b) => {
                let (c, l) = count_returns(b, in_loop);
                count += c;
                any_loop |= l;
            }
            Stmt::If { then_br, else_br, .. } => {
                let (c1, l1) = count_returns(std::slice::from_ref(then_br.as_ref()), in_loop);
                count += c1;
                any_loop |= l1;
                if let Some(eb) = else_br {
                    let (c2, l2) = count_returns(std::slice::from_ref(eb.as_ref()), in_loop);
                    count += c2;
                    any_loop |= l2;
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::For { body, .. } => {
                let (c, l) = count_returns(std::slice::from_ref(body.as_ref()), true);
                count += c;
                any_loop |= l;
            }
            Stmt::Switch { cases, .. } => {
                for ca in cases {
                    let (c, l) = count_returns(&ca.stmts, true);
                    count += c;
                    any_loop |= l;
                }
            }
            _ => {}
        }
    }
    (count, any_loop)
}
