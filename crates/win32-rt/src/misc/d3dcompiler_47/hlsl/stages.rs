//! Geometry (`gs_4_0`/`4_1`/`5_0`), hull (`hs_5_0`), and domain (`ds_5_0`)
//! entry lowering plus dynamic local-array indexing analysis.

use super::ast::*;
use super::encode::{
    CodeBuf, Mod, Opnd, SigRow, REG_GS_INST_ID, REG_INPUT, REG_OUT_CP_ID, REG_PRIM_ID,
    REG_VDOMAIN, REG_VICP, REG_VOCP, REG_VPC, SWIZ_XYZW, mask_for,
};
use super::lower::{InputDecl, Lowerer, OutputDecl, Symbol, op};
use super::types::{split_semantic, ResKind, Scalar, Type, TypeEnv};
use super::{HlslError, Span};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default)]
pub(super) struct GsMeta {
    pub input_prim: u32,
    pub output_topo: u32,
    pub max_verts: u32,
    pub instances: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct TessMeta {
    pub domain: u32,
    pub in_cp: u32,
    pub out_cp: u32,
    pub partitioning: u32,
    pub output_prim: u32,
    pub max_tessfactor: Option<f32>,
}

pub(super) fn contains_array(ty: &Type, env: &TypeEnv) -> bool {
    match ty {
        Type::Array(..) => true,
        Type::Struct(id) => env.structs[*id].fields.iter().any(|f| contains_array(&f.ty, env)),
        _ => false,
    }
}

fn is_simple_const_int(e: &Expr, consts: &HashMap<String, (Scalar, u32)>) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Uint(_) => true,
        ExprKind::Ident(n) => consts.contains_key(n),
        ExprKind::Unary(UnOp::Plus | UnOp::Neg, sub) => is_simple_const_int(sub, consts),
        _ => false,
    }
}

fn root_ident(mut e: &Expr) -> Option<&str> {
    loop {
        match &e.kind {
            ExprKind::Ident(n) => return Some(n.as_str()),
            ExprKind::Member { obj, .. } | ExprKind::Index { obj, .. } => e = obj,
            _ => return None,
        }
    }
}

fn scan_expr(e: &Expr, consts: &HashMap<String, (Scalar, u32)>, out: &mut HashSet<String>) {
    match &e.kind {
        ExprKind::Index { obj, index } => {
            if !is_simple_const_int(index, consts) {
                if let Some(name) = root_ident(obj) {
                    out.insert(name.to_owned());
                }
            }
            scan_expr(obj, consts, out);
            scan_expr(index, consts, out);
        }
        ExprKind::InitList(items) => items.iter().for_each(|x| scan_expr(x, consts, out)),
        ExprKind::Unary(_, sub) | ExprKind::Cast(_, sub) | ExprKind::Member { obj: sub, .. } => {
            scan_expr(sub, consts, out);
        }
        ExprKind::Binary(_, a, b) | ExprKind::Assign(_, a, b) => {
            scan_expr(a, consts, out);
            scan_expr(b, consts, out);
        }
        ExprKind::Ternary(a, b, c) => {
            scan_expr(a, consts, out);
            scan_expr(b, consts, out);
            scan_expr(c, consts, out);
        }
        ExprKind::Call { args, .. } => args.iter().for_each(|x| scan_expr(x, consts, out)),
        ExprKind::Method { obj, args, .. } => {
            scan_expr(obj, consts, out);
            args.iter().for_each(|x| scan_expr(x, consts, out));
        }
        ExprKind::Int(_) | ExprKind::Uint(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Ident(_) => {}
    }
}

pub(super) fn collect_dyn_indexed_names(
    stmts: &[Stmt],
    consts: &HashMap<String, (Scalar, u32)>,
    out: &mut HashSet<String>,
) {
    for s in stmts {
        match s {
            Stmt::Empty | Stmt::Break(_) | Stmt::Continue(_) | Stmt::Discard(_) => {}
            Stmt::Block(b) => collect_dyn_indexed_names(b, consts, out),
            Stmt::Vars(vs) => {
                for v in vs {
                    if let Some(ref init) = v.init {
                        scan_expr(init, consts, out);
                    }
                }
            }
            Stmt::Expr(e) => scan_expr(e, consts, out),
            Stmt::Return(e, _) => {
                if let Some(ref e) = e {
                    scan_expr(e, consts, out);
                }
            }
            Stmt::If { cond, then_br, else_br, .. } => {
                scan_expr(cond, consts, out);
                collect_dyn_indexed_names(std::slice::from_ref(then_br.as_ref()), consts, out);
                if let Some(eb) = else_br {
                    collect_dyn_indexed_names(std::slice::from_ref(eb.as_ref()), consts, out);
                }
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { body, cond, .. } => {
                scan_expr(cond, consts, out);
                collect_dyn_indexed_names(std::slice::from_ref(body.as_ref()), consts, out);
            }
            Stmt::For { init, cond, step, body, .. } => {
                if let Some(i) = init {
                    collect_dyn_indexed_names(std::slice::from_ref(i.as_ref()), consts, out);
                }
                if let Some(c) = cond {
                    scan_expr(c, consts, out);
                }
                if let Some(st) = step {
                    scan_expr(st, consts, out);
                }
                collect_dyn_indexed_names(std::slice::from_ref(body.as_ref()), consts, out);
            }
            Stmt::Switch { expr, cases, .. } => {
                scan_expr(expr, consts, out);
                for c in cases {
                    collect_dyn_indexed_names(&c.stmts, consts, out);
                }
            }
        }
    }
}

fn attr_str<'b>(a: &'b Attr) -> Result<&'b str, HlslError> {
    if a.args.len() == 1 {
        if let ExprKind::Str(ref s) = a.args[0].kind {
            return Ok(s.as_str());
        }
    }
    Err(HlslError::diag(&a.span, format!("[{}] expects a string literal", a.name)))
}

fn parse_domain(s: &str, span: &Span) -> Result<u32, HlslError> {
    match s.to_ascii_lowercase().as_str() {
        "isoline" => Ok(1),
        "tri" => Ok(2),
        "quad" => Ok(3),
        _ => Err(HlslError::diag(span, format!("unknown tessellation domain '{s}'"))),
    }
}

fn gs_prim_vertices(prim: u32) -> u32 {
    match prim {
        1 => 1,
        2 => 2,
        3 => 3,
        6 => 4,
        7 => 6,
        _ => 0,
    }
}

fn patch_sysval(up: &str, domain: u32, sidx: u32, span: &Span) -> Result<u32, HlslError> {
    match (up, domain) {
        ("SV_TESSFACTOR", 3) => Ok(11),
        ("SV_TESSFACTOR", 2) => Ok(13),
        ("SV_TESSFACTOR", 1) if sidx < 2 => Ok(16 - sidx),
        ("SV_TESSFACTOR", 1) => Err(HlslError::diag(span, "isoline supports at most 2 SV_TessFactor values")),
        ("SV_INSIDETESSFACTOR", 3) => Ok(12),
        ("SV_INSIDETESSFACTOR", 2) => Ok(14),
        (n, _) if n.starts_with("SV_") => Err(HlslError::unsupported(span, format!("patch-constant semantic '{n}'"))),
        _ => Ok(0),
    }
}

struct IndexedLeaf {
    reg_off: u32,
    sname: String,
    sidx: u32,
    sysval: u32,
    scalar: Scalar,
    mask: u8,
}

enum StageCopy {
    ScalarSys { kind: u32, dst_temp: u32 },
    DomainLoc { mask: u8, dst_temp: u32 },
    Indexed { kind: u32, count: u32, elem_slots: u32, dst_xslot: Option<u32>, dst_reg: u32, leaves: Vec<(u32, u32, u8)> },
    PatchConst { vpc_reg: u32, mask: u8, dst_xslot: Option<u32>, dst_reg: u32 },
}

impl<'a> Lowerer<'a> {
    fn flatten_indexed_leaves(
        &self,
        ty: &Type,
        base_off: u32,
        sem: Option<&str>,
        span: &Span,
        out: &mut Vec<IndexedLeaf>,
    ) -> Result<(), HlslError> {
        match ty {
            Type::Struct(id) => {
                let fields = self.env.structs[*id].fields.clone();
                for f in fields {
                    self.flatten_indexed_leaves(&f.ty, base_off + f.reg_offset, f.semantic.as_deref(), span, out)?;
                }
                Ok(())
            }
            Type::Scalar(s) | Type::Vec(s, _) => {
                let Some(raw) = sem else {
                    return Err(HlslError::diag(span, "stage input requires a semantic"));
                };
                let (sname, sidx) = split_semantic(raw);
                let up = sname.to_ascii_uppercase();
                let (sysval, scalar) = match up.as_str() {
                    "SV_POSITION" => (1, Scalar::Float),
                    "SV_RENDERTARGETARRAYINDEX" => (4, Scalar::Uint),
                    "SV_VIEWPORTARRAYINDEX" => (5, Scalar::Uint),
                    n if n.starts_with("SV_") => {
                        return Err(HlslError::unsupported(span, format!("stage input semantic '{raw}'")));
                    }
                    _ => (0, *s),
                };
                out.push(IndexedLeaf {
                    reg_off: base_off,
                    sname,
                    sidx,
                    sysval,
                    scalar,
                    mask: mask_for(ty.lanes().unwrap()),
                });
                Ok(())
            }
            _ => Err(HlslError::unsupported(span, "array or matrix in control-point/primitive input")),
        }
    }

    fn alloc_stage_storage(&mut self, name: &str, ty: &Type, span: &Span) -> Result<(Option<u32>, u32, Symbol), HlslError> {
        let slots = ty.reg_slots(&self.env);
        if !name.is_empty() && self.dyn_locals.contains(name) && contains_array(ty, &self.env) {
            let xslot = self.alloc_xtemp(slots, span)?;
            Ok((Some(xslot), 0, Symbol::IdxLocal { slot: xslot, ty: ty.clone() }))
        } else {
            let reg = self.alloc_temps(slots);
            self.zero_temps(reg, slots);
            Ok((None, reg, Symbol::Local { reg, ty: ty.clone() }))
        }
    }

    fn emit_stage_copies(&mut self, copies: &[StageCopy]) {
        for c in copies {
            match c {
                StageCopy::ScalarSys { kind, dst_temp } => {
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(*dst_temp, 1), Opnd::sys0_scalar(*kind)], &[]);
                }
                StageCopy::DomainLoc { mask, dst_temp } => {
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(*dst_temp, *mask), Opnd::sys0_swiz(REG_VDOMAIN, SWIZ_XYZW)], &[]);
                }
                StageCopy::Indexed { kind, count, elem_slots, dst_xslot, dst_reg, leaves } => {
                    for cp in 0..*count {
                        for &(reg_off, vr, mask) in leaves {
                            let dst = match *dst_xslot {
                                Some(xs) => Opnd::xtemp_dst(xs, cp * elem_slots + reg_off, mask, None),
                                None => Opnd::tmp_dst(dst_reg + cp * elem_slots + reg_off, mask),
                            };
                            self.code.emit(op::MOV, 0, &[dst, Opnd::reg2_swiz(*kind, cp, vr, SWIZ_XYZW)], &[]);
                        }
                    }
                }
                StageCopy::PatchConst { vpc_reg, mask, dst_xslot, dst_reg } => {
                    let dst = match *dst_xslot {
                        Some(xs) => Opnd::xtemp_dst(xs, *dst_reg, *mask, None),
                        None => Opnd::tmp_dst(*dst_reg, *mask),
                    };
                    self.code.emit(op::MOV, 0, &[dst, Opnd::reg_swiz(REG_VPC, *vpc_reg, SWIZ_XYZW, Mod::None)], &[]);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_indexed_input(
        &mut self,
        reg_kind: u32,
        count: u32,
        elem: &Type,
        param_name: &str,
        sem: Option<&str>,
        is_gs: bool,
        use_vocp_sig: bool,
        span: &Span,
        copies: &mut Vec<StageCopy>,
    ) -> Result<(), HlslError> {
        let mut leaves = Vec::new();
        self.flatten_indexed_leaves(elem, 0, sem, span, &mut leaves)?;
        let arr_ty = Type::Array(Box::new(elem.clone()), count);
        let (xslot, reg, sym) = self.alloc_stage_storage(param_name, &arr_ty, span)?;
        let mut mapped = Vec::with_capacity(leaves.len());
        let populate = !use_vocp_sig && self.sig_inputs.is_empty();
        for leaf in leaves {
            let vr = if populate {
                let r = self.next_in_reg;
                self.next_in_reg += 1;
                self.sig_inputs.push(SigRow {
                    semantic_name: leaf.sname.clone(),
                    semantic_index: leaf.sidx,
                    system_value: leaf.sysval,
                    component_type: leaf.scalar.sig_component(),
                    register: r,
                    mask: leaf.mask,
                    rw_mask: leaf.mask,
                });
                r
            } else {
                let table = if use_vocp_sig { &self.sig_outputs } else { &self.sig_inputs };
                table
                    .iter()
                    .find(|row| row.semantic_name.eq_ignore_ascii_case(&leaf.sname) && row.semantic_index == leaf.sidx)
                    .map(|row| row.register)
                    .ok_or_else(|| {
                        HlslError::diag(span, format!("patch input {}{} does not match stage signature", leaf.sname, leaf.sidx))
                    })?
            };
            let (dcl_op, sysval) = if is_gs && leaf.sysval != 0 {
                (op::DCL_INPUT_SIV, Some(leaf.sysval))
            } else {
                (op::DCL_INPUT, None)
            };
            if !self.in_decls.iter().any(|d| d.reg_kind == reg_kind && d.reg_idx == vr && d.dim0 == Some(count)) {
                self.in_decls.push(InputDecl {
                    reg_kind,
                    reg_idx: vr,
                    dim0: Some(count),
                    mask: leaf.mask,
                    dcl_op,
                    dcl_flags: 0,
                    sysval,
                    scalar_sys: None,
                    dst_temp: 0,
                });
            }
            mapped.push((leaf.reg_off, vr, leaf.mask));
        }
        copies.push(StageCopy::Indexed {
            kind: reg_kind,
            count,
            elem_slots: elem.reg_slots(&self.env),
            dst_xslot: xslot,
            dst_reg: reg,
            leaves: mapped,
        });
        if !param_name.is_empty() {
            self.insert_local(param_name.to_owned(), sym);
        }
        Ok(())
    }

    fn bind_patch_sig(
        &mut self,
        ty: &Type,
        base_off: u32,
        xslot: Option<u32>,
        sem: Option<&str>,
        idx_off: u32,
        domain: u32,
        is_input: bool,
        span: &Span,
        copies: &mut Vec<StageCopy>,
    ) -> Result<(), HlslError> {
        match ty {
            Type::Struct(id) => {
                let fields = self.env.structs[*id].fields.clone();
                for f in fields {
                    self.bind_patch_sig(
                        &f.ty,
                        base_off + f.reg_offset,
                        xslot,
                        f.semantic.as_deref(),
                        0,
                        domain,
                        is_input,
                        span,
                        copies,
                    )?;
                }
                Ok(())
            }
            Type::Array(elem, n) => {
                let er = elem.reg_slots(&self.env);
                for i in 0..*n {
                    self.bind_patch_sig(elem, base_off + i * er, xslot, sem, idx_off + i, domain, is_input, span, copies)?;
                }
                Ok(())
            }
            Type::Scalar(s) | Type::Vec(s, _) => {
                let Some(raw) = sem else {
                    return Err(HlslError::diag(span, "patch-constant member requires a semantic"));
                };
                let (sname, base_idx) = split_semantic(raw);
                let sidx = base_idx + idx_off;
                let up = sname.to_ascii_uppercase();
                let sysval = patch_sysval(&up, domain, sidx, span)?;
                let mask = mask_for(ty.lanes().unwrap());
                let r = self.next_pc_reg;
                self.next_pc_reg += 1;
                if self.sig_patch_constants.iter().any(|row| row.register == r && row.mask & mask != 0) {
                    return Err(HlslError::diag(span, format!("duplicate patch-constant semantic '{raw}'")));
                }
                self.sig_patch_constants.push(SigRow {
                    semantic_name: sname,
                    semantic_index: sidx,
                    system_value: sysval,
                    component_type: s.sig_component(),
                    register: r,
                    mask,
                    rw_mask: if is_input { mask } else { 0 },
                });
                if is_input {
                    self.in_decls.push(InputDecl {
                        reg_kind: REG_VPC,
                        reg_idx: r,
                        dim0: None,
                        mask,
                        dcl_op: op::DCL_INPUT,
                        dcl_flags: 0,
                        sysval: None,
                        scalar_sys: None,
                        dst_temp: 0,
                    });
                    copies.push(StageCopy::PatchConst { vpc_reg: r, mask, dst_xslot: xslot, dst_reg: base_off });
                } else {
                    self.out_decls.push(OutputDecl {
                        reg_idx: r,
                        mask,
                        dcl_op: if sysval != 0 { op::DCL_OUTPUT_SIV } else { op::DCL_OUTPUT },
                        sysval: (sysval != 0).then_some(sysval),
                    });
                }
                Ok(())
            }
            _ => Err(HlslError::unsupported(span, "matrix in patch-constant signature")),
        }
    }

    pub(super) fn lower_geometry_entry(&mut self, func: &'a FuncDef) -> Result<(), HlslError> {
        let mut max_verts = None;
        let mut instances = None;
        for a in &func.attrs {
            if a.name.eq_ignore_ascii_case("maxvertexcount") {
                if a.args.len() != 1 {
                    return Err(HlslError::diag(&a.span, "[maxvertexcount] expects 1 integer"));
                }
                let n = self.eval_const_i64(&a.args[0])?;
                if !(1..=1024).contains(&n) {
                    return Err(HlslError::diag(&a.span, "[maxvertexcount] must be 1..1024"));
                }
                max_verts = Some(n as u32);
            } else if a.name.eq_ignore_ascii_case("instance") {
                if self.profile.major < 5 {
                    return Err(HlslError::diag(&a.span, "[instance] requires gs_5_0"));
                }
                if a.args.len() != 1 {
                    return Err(HlslError::diag(&a.span, "[instance] expects 1 integer"));
                }
                let k = self.eval_const_i64(&a.args[0])?;
                if !(1..=32).contains(&k) {
                    return Err(HlslError::diag(&a.span, "[instance] must be 1..32"));
                }
                instances = Some(k as u32);
            } else if a.name.eq_ignore_ascii_case("RootSignature") {
                self.parse_embedded_rootsig(a)?;
            }
        }
        let max_verts = max_verts.ok_or_else(|| HlslError::diag(&func.span, "geometry shader requires [maxvertexcount(N)]"))?;
        if self.env.resolve(&func.ret)? != Type::Void {
            return Err(HlslError::diag(&func.span, "geometry shader must return void"));
        }

        let body = func.body.as_ref().unwrap();
        self.dyn_locals.clear();
        collect_dyn_indexed_names(body, &self.const_scalars, &mut self.dyn_locals);
        self.scopes.push(HashMap::new());
        let mut copies = Vec::new();
        let mut input_prim = None;
        let mut output_topo = None;
        let mut stream_elem: Option<(Type, Span)> = None;

        for p in &func.params {
            let pty = self.resolve_with_dims(&p.ty, &p.dims)?;
            let sem = Self::find_semantic(&p.bindings).map(|(s, _)| s);
            if let Some(prim) = p.gs_prim {
                let want = gs_prim_vertices(prim);
                let Type::Array(elem, count) = pty else {
                    return Err(HlslError::diag(&p.span, "geometry primitive input must be an array"));
                };
                if count != want {
                    return Err(HlslError::diag(&p.span, format!("primitive expects {want} vertices, got {count}")));
                }
                if input_prim.replace(prim).is_some() {
                    return Err(HlslError::diag(&p.span, "duplicate geometry primitive input"));
                }
                self.bind_indexed_input(REG_INPUT, count, &elem, &p.name, sem.as_deref(), true, false, &p.span, &mut copies)?;
            } else if let Type::Resource(ResKind::Stream { topo, elem }) = pty {
                if !matches!(p.dir, ParamDir::InOut | ParamDir::Out) {
                    return Err(HlslError::diag(&p.span, "geometry stream parameter must be inout"));
                }
                if output_topo.replace(topo).is_some() {
                    return Err(HlslError::unsupported(&p.span, "multiple geometry output streams"));
                }
                stream_elem = Some(((*elem).clone(), p.span.clone()));
                if !p.name.is_empty() {
                    self.insert_local(p.name.clone(), Symbol::Stream { elem: *elem });
                }
            } else if let Some(ref raw) = sem {
                let up = split_semantic(raw).0.to_ascii_uppercase();
                let kind = match up.as_str() {
                    "SV_PRIMITIVEID" => REG_PRIM_ID,
                    "SV_GSINSTANCEID" => {
                        if instances.is_none() {
                            return Err(HlslError::diag(&p.span, "SV_GSInstanceID requires [instance(K)]"));
                        }
                        REG_GS_INST_ID
                    }
                    _ => return Err(HlslError::diag(&p.span, format!("unsupported geometry input semantic '{raw}'"))),
                };
                let reg = self.alloc_temp();
                self.in_decls.push(InputDecl {
                    reg_kind: kind,
                    reg_idx: 0,
                    dim0: None,
                    mask: 1,
                    dcl_op: op::DCL_INPUT,
                    dcl_flags: 0,
                    sysval: None,
                    scalar_sys: Some(kind),
                    dst_temp: reg,
                });
                copies.push(StageCopy::ScalarSys { kind, dst_temp: reg });
                if !p.name.is_empty() {
                    self.insert_local(p.name.clone(), Symbol::Local { reg, ty: Type::Scalar(Scalar::Uint) });
                }
            } else {
                return Err(HlslError::diag(&p.span, "unsupported geometry shader parameter"));
            }
        }
        let input_prim = input_prim.ok_or_else(|| HlslError::diag(&func.span, "geometry shader missing primitive input"))?;
        let output_topo = output_topo.ok_or_else(|| HlslError::diag(&func.span, "geometry shader missing output stream"))?;
        let (selem, sspan) = stream_elem.unwrap();
        self.declare_entry_output(&selem, None, &sspan)?;
        self.gs = Some(GsMeta { input_prim, output_topo, max_verts, instances });
        self.emit_stage_copies(&copies);
        self.run_entry_body(body, Type::Void, 0, &[], &func.span)?;
        self.scopes.pop();
        Ok(())
    }

    pub(super) fn lower_hull_entry(&mut self, func: &'a FuncDef) -> Result<(), HlslError> {
        let mut domain = None;
        let mut partitioning = None;
        let mut output_prim = None;
        let mut out_cp = None;
        let mut pcf_name: Option<(String, Span)> = None;
        let mut max_tf = None;
        for a in &func.attrs {
            if a.name.eq_ignore_ascii_case("domain") {
                domain = Some(parse_domain(attr_str(a)?, &a.span)?);
            } else if a.name.eq_ignore_ascii_case("partitioning") {
                let s = attr_str(a)?;
                partitioning = Some(match s.to_ascii_lowercase().as_str() {
                    "integer" => 1,
                    "pow2" => 2,
                    "fractional_odd" => 3,
                    "fractional_even" => 4,
                    _ => return Err(HlslError::diag(&a.span, format!("unknown partitioning '{s}'"))),
                });
            } else if a.name.eq_ignore_ascii_case("outputtopology") {
                let s = attr_str(a)?;
                output_prim = Some(match s.to_ascii_lowercase().as_str() {
                    "point" => 1,
                    "line" => 2,
                    "triangle_cw" => 3,
                    "triangle_ccw" => 4,
                    _ => return Err(HlslError::diag(&a.span, format!("unknown outputtopology '{s}'"))),
                });
            } else if a.name.eq_ignore_ascii_case("outputcontrolpoints") {
                if a.args.len() != 1 {
                    return Err(HlslError::diag(&a.span, "[outputcontrolpoints] expects 1 integer"));
                }
                let n = self.eval_const_i64(&a.args[0])?;
                if !(1..=32).contains(&n) {
                    return Err(HlslError::diag(&a.span, "[outputcontrolpoints] must be 1..32"));
                }
                out_cp = Some(n as u32);
            } else if a.name.eq_ignore_ascii_case("patchconstantfunc") {
                pcf_name = Some((attr_str(a)?.to_owned(), a.span.clone()));
            } else if a.name.eq_ignore_ascii_case("maxtessfactor") {
                if a.args.len() != 1 {
                    return Err(HlslError::diag(&a.span, "[maxtessfactor] expects 1 float"));
                }
                let bits = self.eval_const_scalar(&a.args[0], Scalar::Float)?;
                let v = f32::from_bits(bits);
                if !(1.0..=64.0).contains(&v) {
                    return Err(HlslError::diag(&a.span, "[maxtessfactor] must be in [1, 64]"));
                }
                max_tf = Some(v);
            } else if a.name.eq_ignore_ascii_case("RootSignature") {
                self.parse_embedded_rootsig(a)?;
            }
        }
        let domain = domain.ok_or_else(|| HlslError::diag(&func.span, "hull shader requires [domain(...)]"))?;
        let partitioning = partitioning.ok_or_else(|| HlslError::diag(&func.span, "hull shader requires [partitioning(...)]"))?;
        let output_prim = output_prim.ok_or_else(|| HlslError::diag(&func.span, "hull shader requires [outputtopology(...)]"))?;
        let out_cp = out_cp.ok_or_else(|| HlslError::diag(&func.span, "hull shader requires [outputcontrolpoints(N)]"))?;
        let (pcf, pcf_span) = pcf_name.ok_or_else(|| HlslError::diag(&func.span, "hull shader requires [patchconstantfunc(...)]"))?;
        let Some(pcf_idx) = self.funcs.iter().position(|f| f.name == pcf) else {
            return Err(HlslError::diag(&pcf_span, format!("patchconstantfunc '{pcf}' not found")));
        };
        let pcf_func = self.funcs[pcf_idx];

        let mut in_cp = None;
        let mut phases = CodeBuf::new();

        // Phase 1: hs_control_point_phase
        self.reset_phase();
        let cp_body = func.body.as_ref().unwrap();
        collect_dyn_indexed_names(cp_body, &self.const_scalars, &mut self.dyn_locals);
        self.scopes.push(HashMap::new());
        let mut copies = Vec::new();
        for p in &func.params {
            let pty = self.resolve_with_dims(&p.ty, &p.dims)?;
            let sem = Self::find_semantic(&p.bindings).map(|(s, _)| s);
            if let Type::Resource(ResKind::InputPatch { elem, count }) = pty {
                if in_cp.is_some_and(|c| c != count) {
                    return Err(HlslError::diag(&p.span, "conflicting InputPatch control point count"));
                }
                in_cp = Some(count);
                self.bind_indexed_input(REG_VICP, count, &elem, &p.name, sem.as_deref(), false, false, &p.span, &mut copies)?;
            } else if let Some(ref raw) = sem {
                let kind = match split_semantic(raw).0.to_ascii_uppercase().as_str() {
                    "SV_OUTPUTCONTROLPOINTID" => REG_OUT_CP_ID,
                    "SV_PRIMITIVEID" => REG_PRIM_ID,
                    _ => return Err(HlslError::diag(&p.span, format!("unsupported hull input semantic '{raw}'"))),
                };
                let reg = self.alloc_temp();
                self.in_decls.push(InputDecl {
                    reg_kind: kind, reg_idx: 0, dim0: None, mask: 1,
                    dcl_op: op::DCL_INPUT, dcl_flags: 0, sysval: None, scalar_sys: Some(kind), dst_temp: reg,
                });
                copies.push(StageCopy::ScalarSys { kind, dst_temp: reg });
                if !p.name.is_empty() {
                    self.insert_local(p.name.clone(), Symbol::Local { reg, ty: Type::Scalar(Scalar::Uint) });
                }
            } else {
                return Err(HlslError::diag(&p.span, "unsupported hull control-point parameter"));
            }
        }
        let cp_ret_ty = self.env.resolve(&func.ret)?;
        let cp_ret_reg = if cp_ret_ty != Type::Void {
            let r = self.alloc_temps(cp_ret_ty.reg_slots(&self.env));
            self.zero_temps(r, cp_ret_ty.reg_slots(&self.env));
            r
        } else {
            0
        };
        let cp_ret_sem = Self::find_semantic(&func.ret_bindings).map(|(s, _)| s);
        let mut cp_outs = Vec::new();
        if cp_ret_ty != Type::Void {
            self.declare_entry_output(&cp_ret_ty, cp_ret_sem.as_deref(), &func.span)?;
            cp_outs.push((cp_ret_reg, cp_ret_ty.clone(), cp_ret_sem, func.span.clone()));
        }
        self.emit_stage_copies(&copies);
        self.run_entry_body(cp_body, cp_ret_ty, cp_ret_reg, &cp_outs, &func.span)?;
        self.scopes.pop();
        phases.emit(op::HS_CP_PHASE, 0, &[], &[]);
        self.append_phase_words(&mut phases)?;

        // Phase 2: hs_fork_phase (patch constant function)
        self.reset_phase();
        let pcf_body = pcf_func.body.as_ref().unwrap();
        collect_dyn_indexed_names(pcf_body, &self.const_scalars, &mut self.dyn_locals);
        self.scopes.push(HashMap::new());
        let mut pcf_copies = Vec::new();
        for p in &pcf_func.params {
            let pty = self.resolve_with_dims(&p.ty, &p.dims)?;
            let sem = Self::find_semantic(&p.bindings).map(|(s, _)| s);
            match pty {
                Type::Resource(ResKind::InputPatch { elem, count }) => {
                    if in_cp.is_some_and(|c| c != count) {
                        return Err(HlslError::diag(&p.span, "conflicting InputPatch control point count in patchconstantfunc"));
                    }
                    in_cp = Some(count);
                    self.bind_indexed_input(REG_VICP, count, &elem, &p.name, sem.as_deref(), false, false, &p.span, &mut pcf_copies)?;
                }
                Type::Resource(ResKind::OutputPatch { elem, count }) => {
                    if count != out_cp {
                        return Err(HlslError::diag(&p.span, "OutputPatch count disagrees with [outputcontrolpoints]"));
                    }
                    self.bind_indexed_input(REG_VOCP, count, &elem, &p.name, sem.as_deref(), false, true, &p.span, &mut pcf_copies)?;
                }
                _ if sem.is_some() => {
                    let raw = sem.as_ref().unwrap();
                    if !split_semantic(raw).0.eq_ignore_ascii_case("SV_PRIMITIVEID") {
                        return Err(HlslError::diag(&p.span, format!("unsupported patchconstantfunc semantic '{raw}'")));
                    }
                    let reg = self.alloc_temp();
                    self.in_decls.push(InputDecl {
                        reg_kind: REG_PRIM_ID, reg_idx: 0, dim0: None, mask: 1,
                        dcl_op: op::DCL_INPUT, dcl_flags: 0, sysval: None, scalar_sys: Some(REG_PRIM_ID), dst_temp: reg,
                    });
                    pcf_copies.push(StageCopy::ScalarSys { kind: REG_PRIM_ID, dst_temp: reg });
                    if !p.name.is_empty() {
                        self.insert_local(p.name.clone(), Symbol::Local { reg, ty: Type::Scalar(Scalar::Uint) });
                    }
                }
                _ => return Err(HlslError::diag(&p.span, "unsupported patchconstantfunc parameter")),
            }
        }
        let pcf_ret_ty = self.env.resolve(&pcf_func.ret)?;
        let pcf_ret_reg = if pcf_ret_ty != Type::Void {
            let r = self.alloc_temps(pcf_ret_ty.reg_slots(&self.env));
            self.zero_temps(r, pcf_ret_ty.reg_slots(&self.env));
            r
        } else {
            return Err(HlslError::diag(&pcf_func.span, "patchconstantfunc must return patch-constant struct"));
        };
        let pcf_ret_sem = Self::find_semantic(&pcf_func.ret_bindings).map(|(s, _)| s);
        let mut dummy = Vec::new();
        self.bind_patch_sig(&pcf_ret_ty, 0, None, pcf_ret_sem.as_deref(), 0, domain, false, &pcf_func.span, &mut dummy)?;
        let pcf_outs = vec![(pcf_ret_reg, pcf_ret_ty.clone(), pcf_ret_sem, pcf_func.span.clone())];
        self.emit_stage_copies(&pcf_copies);
        self.run_entry_body(pcf_body, pcf_ret_ty, pcf_ret_reg, &pcf_outs, &pcf_func.span)?;
        self.scopes.pop();
        phases.emit(op::HS_FORK_PHASE, 0, &[], &[]);
        self.append_phase_words(&mut phases)?;

        let in_cp = in_cp.ok_or_else(|| HlslError::diag(&func.span, "hull shader requires an InputPatch<T, N> parameter"))?;
        self.tess = Some(TessMeta { domain, in_cp, out_cp, partitioning, output_prim, max_tessfactor: max_tf });
        self.code = phases;
        Ok(())
    }

    pub(super) fn lower_domain_entry(&mut self, func: &'a FuncDef) -> Result<(), HlslError> {
        let mut domain = None;
        for a in &func.attrs {
            if a.name.eq_ignore_ascii_case("domain") {
                domain = Some(parse_domain(attr_str(a)?, &a.span)?);
            } else if a.name.eq_ignore_ascii_case("RootSignature") {
                self.parse_embedded_rootsig(a)?;
            }
        }
        let domain = domain.ok_or_else(|| HlslError::diag(&func.span, "domain shader requires [domain(...)]"))?;

        let body = func.body.as_ref().unwrap();
        self.dyn_locals.clear();
        collect_dyn_indexed_names(body, &self.const_scalars, &mut self.dyn_locals);
        self.scopes.push(HashMap::new());
        let mut copies = Vec::new();
        let mut in_cp = None;
        let mut out_params = Vec::new();

        for p in &func.params {
            let pty = self.resolve_with_dims(&p.ty, &p.dims)?;
            let sem = Self::find_semantic(&p.bindings).map(|(s, _)| s);
            if matches!(p.dir, ParamDir::Out) {
                let slots = pty.reg_slots(&self.env);
                let reg = self.alloc_temps(slots);
                self.zero_temps(reg, slots);
                out_params.push((reg, pty.clone(), p.bindings.clone(), p.span.clone()));
                if !p.name.is_empty() {
                    self.insert_local(p.name.clone(), Symbol::Local { reg, ty: pty });
                }
                continue;
            }
            if let Type::Resource(ResKind::OutputPatch { elem, count }) = pty {
                if in_cp.replace(count).is_some() {
                    return Err(HlslError::diag(&p.span, "duplicate OutputPatch parameter in domain shader"));
                }
                self.bind_indexed_input(REG_VICP, count, &elem, &p.name, sem.as_deref(), false, false, &p.span, &mut copies)?;
            } else if let Some(ref raw) = sem {
                match split_semantic(raw).0.to_ascii_uppercase().as_str() {
                    "SV_DOMAINLOCATION" => {
                        let mask = if domain == 2 { 7 } else { 3 };
                        let reg = self.alloc_temp();
                        self.zero_temps(reg, 1);
                        self.in_decls.push(InputDecl {
                            reg_kind: REG_VDOMAIN, reg_idx: 0, dim0: None, mask,
                            dcl_op: op::DCL_INPUT, dcl_flags: 0, sysval: None, scalar_sys: None, dst_temp: reg,
                        });
                        copies.push(StageCopy::DomainLoc { mask, dst_temp: reg });
                        if !p.name.is_empty() {
                            self.insert_local(p.name.clone(), Symbol::Local { reg, ty: Type::vec(Scalar::Float, if domain == 2 { 3 } else { 2 }) });
                        }
                    }
                    "SV_PRIMITIVEID" => {
                        let reg = self.alloc_temp();
                        self.in_decls.push(InputDecl {
                            reg_kind: REG_PRIM_ID, reg_idx: 0, dim0: None, mask: 1,
                            dcl_op: op::DCL_INPUT, dcl_flags: 0, sysval: None, scalar_sys: Some(REG_PRIM_ID), dst_temp: reg,
                        });
                        copies.push(StageCopy::ScalarSys { kind: REG_PRIM_ID, dst_temp: reg });
                        if !p.name.is_empty() {
                            self.insert_local(p.name.clone(), Symbol::Local { reg, ty: Type::Scalar(Scalar::Uint) });
                        }
                    }
                    _ => {
                        let (xslot, reg, sym) = self.alloc_stage_storage(&p.name, &pty, &p.span)?;
                        self.bind_patch_sig(&pty, reg, xslot, Some(raw.as_str()), 0, domain, true, &p.span, &mut copies)?;
                        if !p.name.is_empty() {
                            self.insert_local(p.name.clone(), sym);
                        }
                    }
                }
            } else {
                let (xslot, reg, sym) = self.alloc_stage_storage(&p.name, &pty, &p.span)?;
                self.bind_patch_sig(&pty, reg, xslot, None, 0, domain, true, &p.span, &mut copies)?;
                if !p.name.is_empty() {
                    self.insert_local(p.name.clone(), sym);
                }
            }
        }
        let in_cp = in_cp.ok_or_else(|| HlslError::diag(&func.span, "domain shader requires an OutputPatch<T, N> parameter"))?;
        self.tess = Some(TessMeta { domain, in_cp, ..TessMeta::default() });
        self.entry_out_params = out_params;
        let ret_ty = self.env.resolve(&func.ret)?;
        let ret_reg = if ret_ty != Type::Void {
            let r = self.alloc_temps(ret_ty.reg_slots(&self.env));
            self.zero_temps(r, ret_ty.reg_slots(&self.env));
            r
        } else {
            0
        };
        let ret_sem = Self::find_semantic(&func.ret_bindings).map(|(s, _)| s);
        let mut outs = Vec::new();
        if ret_ty != Type::Void {
            outs.push((ret_reg, ret_ty.clone(), ret_sem, func.span.clone()));
        }
        for (reg, ty, binds, sp) in &self.entry_out_params {
            outs.push((*reg, ty.clone(), Self::find_semantic(binds).map(|(s, _)| s), sp.clone()));
        }
        for (_, ty, sem, sp) in &outs {
            self.declare_entry_output(ty, sem.as_deref(), sp)?;
        }
        self.emit_stage_copies(&copies);
        self.run_entry_body(body, ret_ty, ret_reg, &outs, &func.span)?;
        self.scopes.pop();
        Ok(())
    }

    fn reset_phase(&mut self) {
        self.next_temp = 0;
        self.xtemps.clear();
        self.in_decls.clear();
        self.out_decls.clear();
        self.entry_out_params.clear();
        self.dyn_locals.clear();
        self.code = CodeBuf::new();
    }

    fn append_phase_words(&self, out: &mut CodeBuf) -> Result<(), HlslError> {
        if self.next_temp > 4096 {
            return Err(HlslError::Diagnostic(format!("error: hull phase uses {} temps (max 4096)", self.next_temp)));
        }
        self.emit_io_and_temp_decls(out);
        out.words.extend_from_slice(&self.code.words);
        Ok(())
    }
}
