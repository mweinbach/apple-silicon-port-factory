//! Recursive-descent HLSL parser with operator-precedence expressions.

use super::ast::*;
use super::lex::{TokKind, Token};
use super::{HlslError, Span};
use std::collections::HashSet;

pub(super) fn parse(tokens: &[Token]) -> Result<Module, HlslError> {
    let mut p = Parser { tokens, pos: 0, type_names: builtin_type_names() };
    let mut items = Vec::new();
    while !p.at(&TokKind::Eof) {
        if p.eat(&TokKind::Semi) {
            continue;
        }
        p.parse_item(&mut items)?;
    }
    Ok(Module { items })
}

fn builtin_type_names() -> HashSet<String> {
    let mut s = HashSet::new();
    for base in [
        "void", "bool", "int", "uint", "dword", "float", "half", "double", "string",
        "min16float", "min10float", "min16int", "min12int", "min16uint", "snorm", "unorm",
        "matrix", "vector", "Texture1D", "Texture1DArray", "Texture2D", "Texture2DArray",
        "Texture3D", "TextureCube", "TextureCubeArray", "Texture2DMS", "Texture2DMSArray",
        "Buffer", "StructuredBuffer", "ByteAddressBuffer", "RWBuffer", "RWTexture1D",
        "RWTexture1DArray", "RWTexture2D", "RWTexture2DArray", "RWTexture3D",
        "RWStructuredBuffer", "RWByteAddressBuffer", "AppendStructuredBuffer",
        "ConsumeStructuredBuffer", "SamplerState", "SamplerComparisonState", "sampler",
        "sampler1D", "sampler2D", "sampler3D", "samplerCUBE",
        "PointStream", "LineStream", "TriangleStream", "InputPatch", "OutputPatch",
    ] {
        s.insert(base.to_owned());
    }
    for sc in ["bool", "int", "uint", "dword", "float", "half", "double", "min16float", "min16int", "min16uint"] {
        for n in 1..=4 {
            s.insert(format!("{sc}{n}"));
            for m in 1..=4 {
                s.insert(format!("{sc}{n}x{m}"));
            }
        }
    }
    s
}

fn is_qualifier(name: &str) -> bool {
    matches!(
        name,
        "static"
            | "const"
            | "extern"
            | "uniform"
            | "groupshared"
            | "shared"
            | "precise"
            | "volatile"
            | "globallycoherent"
            | "row_major"
            | "column_major"
            | "linear"
            | "centroid"
            | "nointerpolation"
            | "noperspective"
            | "sample"
            | "snorm"
            | "unorm"
            | "inline"
    )
}

fn is_template_type(name: &str) -> bool {
    matches!(
        name,
        "vector"
            | "matrix"
            | "Texture1D"
            | "Texture1DArray"
            | "Texture2D"
            | "Texture2DArray"
            | "Texture3D"
            | "TextureCube"
            | "TextureCubeArray"
            | "Texture2DMS"
            | "Texture2DMSArray"
            | "Buffer"
            | "StructuredBuffer"
            | "RWBuffer"
            | "RWTexture1D"
            | "RWTexture1DArray"
            | "RWTexture2D"
            | "RWTexture2DArray"
            | "RWTexture3D"
            | "RWStructuredBuffer"
            | "AppendStructuredBuffer"
            | "ConsumeStructuredBuffer"
            | "PointStream"
            | "LineStream"
            | "TriangleStream"
            | "InputPatch"
            | "OutputPatch"
    )
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    type_names: HashSet<String>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &'a Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn span(&self) -> Span {
        self.peek().span.clone()
    }

    fn bump(&mut self) -> &'a Token {
        let t = self.peek();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn at(&self, k: &TokKind) -> bool {
        &self.peek().kind == k
    }

    fn at_kw(&self, kw: &str) -> bool {
        matches!(&self.peek().kind, TokKind::Ident(s) if s == kw)
    }

    fn eat(&mut self, k: &TokKind) -> bool {
        if self.at(k) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.at_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, k: &TokKind, what: &str) -> Result<(), HlslError> {
        if self.eat(k) {
            Ok(())
        } else {
            Err(HlslError::diag(&self.span(), format!("expected {what}")))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<(String, Span), HlslError> {
        let t = self.peek();
        if let TokKind::Ident(s) = &t.kind {
            let out = (s.clone(), t.span.clone());
            self.bump();
            Ok(out)
        } else {
            Err(HlslError::diag(&t.span, format!("expected {what}")))
        }
    }

    fn parse_attrs(&mut self) -> Result<Vec<Attr>, HlslError> {
        let mut attrs = Vec::new();
        while self.eat(&TokKind::LBracket) {
            let span = self.span();
            let (name, _) = self.expect_ident("attribute name")?;
            let mut args = Vec::new();
            if self.eat(&TokKind::LParen) {
                if !self.at(&TokKind::RParen) {
                    loop {
                        args.push(self.parse_assign()?);
                        if !self.eat(&TokKind::Comma) {
                            break;
                        }
                    }
                }
                self.expect(&TokKind::RParen, "')'")?;
            }
            self.expect(&TokKind::RBracket, "']'")?;
            attrs.push(Attr { name, args, span });
        }
        Ok(attrs)
    }

    fn parse_qualifiers(&mut self) -> Result<Qualifiers, HlslError> {
        let mut q = Qualifiers::default();
        loop {
            let TokKind::Ident(ref kw) = self.peek().kind else { break };
            if !is_qualifier(kw) {
                break;
            }
            match kw.as_str() {
                "static" => q.is_static = true,
                "const" => q.is_const = true,
                "uniform" => q.is_uniform = true,
                "groupshared" => q.is_groupshared = true,
                "precise" => {}
                "row_major" => q.row_major = Some(true),
                "column_major" => q.row_major = Some(false),
                "nointerpolation" => q.interp.nointerpolation = true,
                "noperspective" => q.interp.noperspective = true,
                "centroid" => q.interp.centroid = true,
                "sample" => q.interp.sample = true,
                "linear" => {}
                "globallycoherent" => {
                    return Err(HlslError::unsupported(&self.span(), "globallycoherent qualifier"));
                }
                "extern" | "shared" | "volatile" | "snorm" | "unorm" | "inline" => {}
                _ => unreachable!(),
            }
            self.bump();
        }
        Ok(q)
    }

    fn is_type_start(&self) -> bool {
        match &self.peek().kind {
            TokKind::Ident(s) => is_qualifier(s) || self.type_names.contains(s) || s == "struct",
            _ => false,
        }
    }

    fn parse_type(&mut self) -> Result<TypeSpec, HlslError> {
        let quals = self.parse_qualifiers()?;
        let span = self.span();
        self.eat_kw("struct");
        let (name, _) = self.expect_ident("type name")?;
        let mut args = Vec::new();
        if is_template_type(&name) && self.eat(&TokKind::Lt) {
            loop {
                if let TokKind::Int(v) = self.peek().kind {
                    if v <= 0 || v > 32 {
                        return Err(HlslError::diag(&self.span(), "invalid template dimension"));
                    }
                    self.bump();
                    args.push(TypeArg::Int(v as u32));
                } else {
                    args.push(TypeArg::Type(self.parse_type()?));
                }
                if !self.eat(&TokKind::Comma) {
                    break;
                }
            }
            self.expect(&TokKind::Gt, "'>'")?;
        }
        Ok(TypeSpec { name, args, quals, span })
    }

    fn parse_dims(&mut self) -> Result<Vec<Option<Expr>>, HlslError> {
        let mut dims = Vec::new();
        while self.eat(&TokKind::LBracket) {
            if self.eat(&TokKind::RBracket) {
                dims.push(None);
            } else {
                let e = self.parse_expr()?;
                self.expect(&TokKind::RBracket, "']'")?;
                dims.push(Some(e));
            }
        }
        Ok(dims)
    }

    fn parse_bindings(&mut self) -> Result<Vec<Binding>, HlslError> {
        let mut out = Vec::new();
        while self.eat(&TokKind::Colon) {
            let span = self.span();
            let (kw, _) = self.expect_ident("semantic or register binding")?;
            if kw.eq_ignore_ascii_case("register") && self.eat(&TokKind::LParen) {
                let (reg, rspan) = self.expect_ident("register slot")?;
                let mut chars = reg.chars();
                let prefix = chars.next().unwrap_or('\0').to_ascii_lowercase();
                let index = chars
                    .as_str()
                    .parse::<u32>()
                    .map_err(|_| HlslError::diag(&rspan, format!("invalid register '{reg}'")))?;
                if !matches!(prefix, 'b' | 't' | 'u' | 's' | 'c') {
                    return Err(HlslError::diag(&rspan, format!("invalid register '{reg}'")));
                }
                let mut space = 0u32;
                if self.eat(&TokKind::Comma) {
                    let (sp, sspan) = self.expect_ident("register space")?;
                    let num = sp
                        .strip_prefix("space")
                        .or_else(|| sp.strip_prefix("SPACE"))
                        .and_then(|n| n.parse::<u32>().ok())
                        .ok_or_else(|| HlslError::diag(&sspan, format!("invalid space '{sp}'")))?;
                    space = num;
                }
                self.expect(&TokKind::RParen, "')'")?;
                out.push(Binding { kind: BindingKind::Register { prefix, index, space }, span });
            } else if kw.eq_ignore_ascii_case("packoffset") && self.eat(&TokKind::LParen) {
                let (reg, rspan) = self.expect_ident("packoffset register")?;
                let index = reg
                    .strip_prefix('c')
                    .or_else(|| reg.strip_prefix('C'))
                    .and_then(|n| n.parse::<u32>().ok())
                    .ok_or_else(|| HlslError::diag(&rspan, format!("invalid packoffset '{reg}'")))?;
                let mut comp = 0u8;
                if self.eat(&TokKind::Dot) {
                    let (c, cspan) = self.expect_ident("packoffset component")?;
                    comp = match c.chars().next().unwrap_or('\0') {
                        'x' | 'r' => 0,
                        'y' | 'g' => 1,
                        'z' | 'b' => 2,
                        'w' | 'a' => 3,
                        _ => return Err(HlslError::diag(&cspan, format!("invalid packoffset component '{c}'"))),
                    };
                }
                self.expect(&TokKind::RParen, "')'")?;
                out.push(Binding { kind: BindingKind::PackOffset { reg: index, comp }, span });
            } else {
                out.push(Binding { kind: BindingKind::Semantic(kw), span });
            }
        }
        Ok(out)
    }

    fn parse_fields(&mut self) -> Result<Vec<StructField>, HlslError> {
        let mut fields = Vec::new();
        self.expect(&TokKind::LBrace, "'{'")?;
        while !self.at(&TokKind::RBrace) && !self.at(&TokKind::Eof) {
            if self.eat(&TokKind::Semi) {
                continue;
            }
            let ty = self.parse_type()?;
            loop {
                let (name, span) = self.expect_ident("field name")?;
                let dims = self.parse_dims()?;
                let bindings = self.parse_bindings()?;
                fields.push(StructField { ty: ty.clone(), name, dims, bindings, span });
                if !self.eat(&TokKind::Comma) {
                    break;
                }
            }
            self.expect(&TokKind::Semi, "';'")?;
        }
        self.expect(&TokKind::RBrace, "'}'")?;
        Ok(fields)
    }

    fn parse_item(&mut self, items: &mut Vec<Item>) -> Result<(), HlslError> {
        let attrs = self.parse_attrs()?;
        if attrs.is_empty() && self.eat_kw("typedef") {
            let ty = self.parse_type()?;
            loop {
                let (name, _) = self.expect_ident("typedef name")?;
                let dims = self.parse_dims()?;
                self.type_names.insert(name.clone());
                items.push(Item::Typedef { name, ty: ty.clone(), dims });
                if !self.eat(&TokKind::Comma) {
                    break;
                }
            }
            self.expect(&TokKind::Semi, "';'")?;
            return Ok(());
        }
        if attrs.is_empty() && self.eat_kw("struct") {
            let span = self.span();
            let (name, _) = self.expect_ident("struct name")?;
            if self.at(&TokKind::Colon) {
                return Err(HlslError::unsupported(&self.span(), "struct inheritance"));
            }
            let fields = self.parse_fields()?;
            self.type_names.insert(name.clone());
            items.push(Item::Struct(StructDef { name: name.clone(), fields, span: span.clone() }));
            if !self.eat(&TokKind::Semi) {
                let ty = TypeSpec { name, args: vec![], quals: Qualifiers::default(), span };
                let decls = self.parse_declarators(ty)?;
                for d in decls {
                    items.push(Item::Global(d));
                }
            }
            return Ok(());
        }
        if attrs.is_empty() && (self.at_kw("cbuffer") || self.at_kw("tbuffer")) {
            let is_tbuf = self.at_kw("tbuffer");
            let span = self.span();
            self.bump();
            if is_tbuf {
                return Err(HlslError::unsupported(&span, "tbuffer"));
            }
            let name = if matches!(self.peek().kind, TokKind::Ident(_)) {
                self.expect_ident("cbuffer name")?.0
            } else {
                "$Globals".to_owned()
            };
            let bindings = self.parse_bindings()?;
            let fields = self.parse_fields()?;
            self.eat(&TokKind::Semi);
            items.push(Item::CBuffer(CBufferDef { name, bindings, fields, span }));
            return Ok(());
        }
        if attrs.is_empty() && (self.at_kw("interface") || self.at_kw("class") || self.at_kw("namespace") || self.at_kw("template")) {
            let span = self.span();
            let (kw, _) = self.expect_ident("keyword")?;
            return Err(HlslError::unsupported(&span, format!("HLSL '{kw}'")));
        }

        let ty = self.parse_type()?;
        let (name, span) = self.expect_ident("declaration name")?;
        if self.eat(&TokKind::LParen) {
            let mut params = Vec::new();
            if !self.at(&TokKind::RParen) {
                loop {
                    if self.eat_kw("void") && self.at(&TokKind::RParen) && params.is_empty() {
                        break;
                    }
                    let mut dir = ParamDir::In;
                    let mut gs_prim = None;
                    let mut pre_uniform = false;
                    loop {
                        if self.eat_kw("inout") {
                            dir = ParamDir::InOut;
                        } else if self.eat_kw("out") {
                            dir = ParamDir::Out;
                        } else if self.eat_kw("in") {
                            dir = ParamDir::In;
                        } else if self.eat_kw("uniform") {
                            pre_uniform = true;
                        } else if self.eat_kw("point") {
                            gs_prim = Some(1);
                        } else if self.eat_kw("line") {
                            gs_prim = Some(2);
                        } else if self.eat_kw("triangle") {
                            gs_prim = Some(3);
                        } else if self.eat_kw("lineadj") {
                            gs_prim = Some(6);
                        } else if self.eat_kw("triangleadj") {
                            gs_prim = Some(7);
                        } else {
                            break;
                        }
                    }
                    let mut pty = self.parse_type()?;
                    if pre_uniform {
                        pty.quals.is_uniform = true;
                    }
                    let pspan = self.span();
                    let pname = if matches!(self.peek().kind, TokKind::Ident(_)) {
                        self.expect_ident("parameter name")?.0
                    } else {
                        String::new()
                    };
                    let dims = self.parse_dims()?;
                    let bindings = self.parse_bindings()?;
                    let default = if self.eat(&TokKind::Eq) {
                        Some(self.parse_assign()?)
                    } else {
                        None
                    };
                    params.push(Param { dir, gs_prim, ty: pty, name: pname, dims, bindings, default, span: pspan });
                    if !self.eat(&TokKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokKind::RParen, "')'")?;
            let ret_bindings = self.parse_bindings()?;
            let body = if self.eat(&TokKind::Semi) {
                None
            } else {
                Some(self.parse_block()?)
            };
            items.push(Item::Function(FuncDef { attrs, ret: ty, name, params, ret_bindings, body, span }));
            return Ok(());
        }

        if !attrs.is_empty() {
            return Err(HlslError::diag(&attrs[0].span, "unexpected attribute on variable"));
        }
        let decls = self.parse_declarators_after_first(ty, name, span)?;
        for d in decls {
            items.push(Item::Global(d));
        }
        Ok(())
    }

    fn parse_declarators(&mut self, ty: TypeSpec) -> Result<Vec<VarDecl>, HlslError> {
        let (name, span) = self.expect_ident("variable name")?;
        self.parse_declarators_after_first(ty, name, span)
    }

    fn parse_declarators_after_first(
        &mut self,
        ty: TypeSpec,
        first_name: String,
        first_span: Span,
    ) -> Result<Vec<VarDecl>, HlslError> {
        let mut out = Vec::new();
        let mut cur = (first_name, first_span);
        loop {
            let dims = self.parse_dims()?;
            let bindings = self.parse_bindings()?;
            let init = if self.eat(&TokKind::Eq) {
                Some(self.parse_init()?)
            } else {
                None
            };
            out.push(VarDecl { ty: ty.clone(), name: cur.0, dims, bindings, init, span: cur.1 });
            if !self.eat(&TokKind::Comma) {
                break;
            }
            cur = self.expect_ident("variable name")?;
        }
        self.expect(&TokKind::Semi, "';'")?;
        Ok(out)
    }

    fn parse_init(&mut self) -> Result<Expr, HlslError> {
        if self.at(&TokKind::LBrace) {
            let span = self.span();
            self.bump();
            let mut elems = Vec::new();
            while !self.at(&TokKind::RBrace) && !self.at(&TokKind::Eof) {
                elems.push(self.parse_init()?);
                if !self.eat(&TokKind::Comma) {
                    break;
                }
            }
            self.expect(&TokKind::RBrace, "'}'")?;
            Ok(Expr { kind: ExprKind::InitList(elems), span })
        } else {
            self.parse_assign()
        }
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, HlslError> {
        self.expect(&TokKind::LBrace, "'{'")?;
        let mut stmts = Vec::new();
        while !self.at(&TokKind::RBrace) && !self.at(&TokKind::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&TokKind::RBrace, "'}'")?;
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, HlslError> {
        let _attrs = self.parse_attrs()?;
        if self.eat(&TokKind::Semi) {
            return Ok(Stmt::Empty);
        }
        if self.at(&TokKind::LBrace) {
            return Ok(Stmt::Block(self.parse_block()?));
        }
        if self.eat_kw("if") {
            let span = self.span();
            self.expect(&TokKind::LParen, "'('")?;
            let cond = self.parse_expr()?;
            self.expect(&TokKind::RParen, "')'")?;
            let then_br = Box::new(self.parse_stmt()?);
            let else_br = if self.eat_kw("else") {
                Some(Box::new(self.parse_stmt()?))
            } else {
                None
            };
            return Ok(Stmt::If { cond, then_br, else_br, span });
        }
        if self.eat_kw("while") {
            let span = self.span();
            self.expect(&TokKind::LParen, "'('")?;
            let cond = self.parse_expr()?;
            self.expect(&TokKind::RParen, "')'")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::While { cond, body, span });
        }
        if self.eat_kw("do") {
            let span = self.span();
            let body = Box::new(self.parse_stmt()?);
            if !self.eat_kw("while") {
                return Err(HlslError::diag(&self.span(), "expected 'while' after 'do' body"));
            }
            self.expect(&TokKind::LParen, "'('")?;
            let cond = self.parse_expr()?;
            self.expect(&TokKind::RParen, "')'")?;
            self.expect(&TokKind::Semi, "';'")?;
            return Ok(Stmt::DoWhile { body, cond, span });
        }
        if self.eat_kw("for") {
            let span = self.span();
            self.expect(&TokKind::LParen, "'('")?;
            let init = if self.eat(&TokKind::Semi) {
                None
            } else if self.looks_like_var_decl() {
                let ty = self.parse_type()?;
                Some(Box::new(Stmt::Vars(self.parse_declarators(ty)?)))
            } else {
                let e = self.parse_expr()?;
                self.expect(&TokKind::Semi, "';'")?;
                Some(Box::new(Stmt::Expr(e)))
            };
            let cond = if self.at(&TokKind::Semi) { None } else { Some(self.parse_expr()?) };
            self.expect(&TokKind::Semi, "';'")?;
            let step = if self.at(&TokKind::RParen) { None } else { Some(self.parse_expr()?) };
            self.expect(&TokKind::RParen, "')'")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::For { init, cond, step, body, span });
        }
        if self.eat_kw("switch") {
            let span = self.span();
            self.expect(&TokKind::LParen, "'('")?;
            let expr = self.parse_expr()?;
            self.expect(&TokKind::RParen, "')'")?;
            self.expect(&TokKind::LBrace, "'{'")?;
            let mut cases = Vec::new();
            while !self.at(&TokKind::RBrace) && !self.at(&TokKind::Eof) {
                let cspan = self.span();
                let label = if self.eat_kw("case") {
                    let e = self.parse_ternary()?;
                    self.expect(&TokKind::Colon, "':'")?;
                    Some(e)
                } else if self.eat_kw("default") {
                    self.expect(&TokKind::Colon, "':'")?;
                    None
                } else {
                    return Err(HlslError::diag(&cspan, "expected 'case' or 'default' in switch"));
                };
                let mut stmts = Vec::new();
                while !self.at(&TokKind::RBrace) && !self.at(&TokKind::Eof) && !self.at_kw("case") && !self.at_kw("default") {
                    stmts.push(self.parse_stmt()?);
                }
                cases.push(SwitchCase { label, stmts, span: cspan });
            }
            self.expect(&TokKind::RBrace, "'}'")?;
            return Ok(Stmt::Switch { expr, cases, span });
        }
        if self.eat_kw("break") {
            let span = self.span();
            self.expect(&TokKind::Semi, "';'")?;
            return Ok(Stmt::Break(span));
        }
        if self.eat_kw("continue") {
            let span = self.span();
            self.expect(&TokKind::Semi, "';'")?;
            return Ok(Stmt::Continue(span));
        }
        if self.eat_kw("discard") {
            let span = self.span();
            self.expect(&TokKind::Semi, "';'")?;
            return Ok(Stmt::Discard(span));
        }
        if self.eat_kw("return") {
            let span = self.span();
            let val = if self.at(&TokKind::Semi) { None } else { Some(self.parse_expr()?) };
            self.expect(&TokKind::Semi, "';'")?;
            return Ok(Stmt::Return(val, span));
        }
        if self.looks_like_var_decl() {
            let ty = self.parse_type()?;
            return Ok(Stmt::Vars(self.parse_declarators(ty)?));
        }
        let e = self.parse_expr()?;
        self.expect(&TokKind::Semi, "';'")?;
        Ok(Stmt::Expr(e))
    }

    fn looks_like_var_decl(&self) -> bool {
        if !self.is_type_start() {
            return false;
        }
        let mut i = self.pos;
        while let TokKind::Ident(s) = &self.tokens[i].kind {
            if is_qualifier(s) || s == "struct" {
                i += 1;
            } else {
                break;
            }
        }
        let TokKind::Ident(name) = &self.tokens[i].kind else { return false };
        if !self.type_names.contains(name) {
            return false;
        }
        i += 1;
        if is_template_type(name) && self.tokens[i].kind == TokKind::Lt {
            let mut depth = 1i32;
            i += 1;
            while i < self.tokens.len() && depth > 0 {
                match self.tokens[i].kind {
                    TokKind::Lt => depth += 1,
                    TokKind::Gt => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
        }
        matches!(self.tokens.get(i).map(|t| &t.kind), Some(TokKind::Ident(_)))
    }

    fn parse_expr(&mut self) -> Result<Expr, HlslError> {
        let mut e = self.parse_assign()?;
        while self.eat(&TokKind::Comma) {
            let span = e.span.clone();
            let r = self.parse_assign()?;
            e = Expr { kind: ExprKind::Binary(BinOp::Comma, Box::new(e), Box::new(r)), span };
        }
        Ok(e)
    }

    fn parse_assign(&mut self) -> Result<Expr, HlslError> {
        let lhs = self.parse_ternary()?;
        let op = match self.peek().kind {
            TokKind::Eq => AssignOp::Set,
            TokKind::PlusEq => AssignOp::Add,
            TokKind::MinusEq => AssignOp::Sub,
            TokKind::StarEq => AssignOp::Mul,
            TokKind::SlashEq => AssignOp::Div,
            TokKind::PercentEq => AssignOp::Rem,
            TokKind::AmpEq => AssignOp::BitAnd,
            TokKind::PipeEq => AssignOp::BitOr,
            TokKind::CaretEq => AssignOp::BitXor,
            TokKind::ShlEq => AssignOp::Shl,
            TokKind::ShrEq => AssignOp::Shr,
            _ => return Ok(lhs),
        };
        let span = self.bump().span.clone();
        let rhs = self.parse_assign()?;
        Ok(Expr { kind: ExprKind::Assign(op, Box::new(lhs), Box::new(rhs)), span })
    }

    fn parse_ternary(&mut self) -> Result<Expr, HlslError> {
        let cond = self.parse_bin(1)?;
        if self.eat(&TokKind::Question) {
            let span = cond.span.clone();
            let t = self.parse_expr()?;
            self.expect(&TokKind::Colon, "':'")?;
            let f = self.parse_ternary()?;
            return Ok(Expr { kind: ExprKind::Ternary(Box::new(cond), Box::new(t), Box::new(f)), span });
        }
        Ok(cond)
    }

    fn bin_prec(k: &TokKind) -> Option<(u8, BinOp)> {
        Some(match k {
            TokKind::OrOr => (1, BinOp::LogOr),
            TokKind::AndAnd => (2, BinOp::LogAnd),
            TokKind::Pipe => (3, BinOp::BitOr),
            TokKind::Caret => (4, BinOp::BitXor),
            TokKind::Amp => (5, BinOp::BitAnd),
            TokKind::EqEq => (6, BinOp::Eq),
            TokKind::BangEq => (6, BinOp::Ne),
            TokKind::Lt => (7, BinOp::Lt),
            TokKind::LtEq => (7, BinOp::Le),
            TokKind::Gt => (7, BinOp::Gt),
            TokKind::GtEq => (7, BinOp::Ge),
            TokKind::Shl => (8, BinOp::Shl),
            TokKind::Shr => (8, BinOp::Shr),
            TokKind::Plus => (9, BinOp::Add),
            TokKind::Minus => (9, BinOp::Sub),
            TokKind::Star => (10, BinOp::Mul),
            TokKind::Slash => (10, BinOp::Div),
            TokKind::Percent => (10, BinOp::Rem),
            _ => return None,
        })
    }

    fn parse_bin(&mut self, min_prec: u8) -> Result<Expr, HlslError> {
        let mut lhs = self.parse_unary()?;
        while let Some((prec, op)) = Self::bin_prec(&self.peek().kind) {
            if prec < min_prec {
                break;
            }
            let span = self.bump().span.clone();
            let rhs = self.parse_bin(prec + 1)?;
            lhs = Expr { kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), span };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr, HlslError> {
        let span = self.span();
        let un = match self.peek().kind {
            TokKind::Plus => Some(UnOp::Plus),
            TokKind::Minus => Some(UnOp::Neg),
            TokKind::Bang => Some(UnOp::Not),
            TokKind::Tilde => Some(UnOp::BitNot),
            TokKind::PlusPlus => Some(UnOp::PreInc),
            TokKind::MinusMinus => Some(UnOp::PreDec),
            _ => None,
        };
        if let Some(op) = un {
            self.bump();
            let sub = self.parse_unary()?;
            return Ok(Expr { kind: ExprKind::Unary(op, Box::new(sub)), span });
        }
        if self.at(&TokKind::LParen) && self.try_looks_like_cast() {
            let save = self.pos;
            self.bump();
            if let Ok(ty) = self.parse_type() {
                if self.eat(&TokKind::RParen) {
                    if let Ok(sub) = self.parse_unary() {
                        return Ok(Expr { kind: ExprKind::Cast(ty, Box::new(sub)), span });
                    }
                }
            }
            self.pos = save;
        }
        self.parse_postfix()
    }

    fn try_looks_like_cast(&self) -> bool {
        let mut i = self.pos + 1;
        while let Some(TokKind::Ident(s)) = self.tokens.get(i).map(|t| &t.kind) {
            if is_qualifier(s) || s == "struct" {
                i += 1;
            } else {
                break;
            }
        }
        let Some(TokKind::Ident(name)) = self.tokens.get(i).map(|t| &t.kind) else { return false };
        if !self.type_names.contains(name) {
            return false;
        }
        i += 1;
        if is_template_type(name) && self.tokens.get(i).map(|t| &t.kind) == Some(&TokKind::Lt) {
            let mut depth = 1i32;
            i += 1;
            while i < self.tokens.len() && depth > 0 {
                match self.tokens[i].kind {
                    TokKind::Lt => depth += 1,
                    TokKind::Gt => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
        }
        if self.tokens.get(i).map(|t| &t.kind) != Some(&TokKind::RParen) {
            return false;
        }
        !matches!(
            self.tokens.get(i + 1).map(|t| &t.kind),
            Some(TokKind::Semi | TokKind::RParen | TokKind::RBracket | TokKind::Comma | TokKind::Eof)
        )
    }

    fn parse_postfix(&mut self) -> Result<Expr, HlslError> {
        let mut e = self.parse_primary()?;
        loop {
            let span = self.span();
            if self.eat(&TokKind::Dot) {
                let (name, _) = self.expect_ident("member or method name")?;
                if self.eat(&TokKind::LParen) {
                    let args = self.parse_arg_list()?;
                    e = Expr { kind: ExprKind::Method { obj: Box::new(e), name, args }, span };
                } else {
                    e = Expr { kind: ExprKind::Member { obj: Box::new(e), name }, span };
                }
            } else if self.eat(&TokKind::LBracket) {
                let index = self.parse_expr()?;
                self.expect(&TokKind::RBracket, "']'")?;
                e = Expr { kind: ExprKind::Index { obj: Box::new(e), index: Box::new(index) }, span };
            } else if self.eat(&TokKind::PlusPlus) {
                e = Expr { kind: ExprKind::Unary(UnOp::PostInc, Box::new(e)), span };
            } else if self.eat(&TokKind::MinusMinus) {
                e = Expr { kind: ExprKind::Unary(UnOp::PostDec, Box::new(e)), span };
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn parse_arg_list(&mut self) -> Result<Vec<Expr>, HlslError> {
        let mut args = Vec::new();
        if !self.at(&TokKind::RParen) {
            loop {
                args.push(self.parse_assign()?);
                if !self.eat(&TokKind::Comma) {
                    break;
                }
            }
        }
        self.expect(&TokKind::RParen, "')'")?;
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr, HlslError> {
        let t = self.peek().clone();
        match t.kind {
            TokKind::Int(v) => { self.bump(); Ok(Expr { kind: ExprKind::Int(v), span: t.span }) }
            TokKind::Uint(v) => { self.bump(); Ok(Expr { kind: ExprKind::Uint(v), span: t.span }) }
            TokKind::Float(v) => { self.bump(); Ok(Expr { kind: ExprKind::Float(v), span: t.span }) }
            TokKind::Bool(v) => { self.bump(); Ok(Expr { kind: ExprKind::Bool(v), span: t.span }) }
            TokKind::Str(mut s) => {
                self.bump();
                while let TokKind::Str(next) = &self.peek().kind {
                    s.push_str(next);
                    self.bump();
                }
                Ok(Expr { kind: ExprKind::Str(s), span: t.span })
            }
            TokKind::Ident(s) => {
                self.bump();
                if self.eat(&TokKind::LParen) {
                    let args = self.parse_arg_list()?;
                    Ok(Expr { kind: ExprKind::Call { callee: s, args }, span: t.span })
                } else {
                    Ok(Expr { kind: ExprKind::Ident(s), span: t.span })
                }
            }
            TokKind::LParen => {
                self.bump();
                let e = self.parse_expr()?;
                self.expect(&TokKind::RParen, "')'")?;
                Ok(e)
            }
            _ => Err(HlslError::diag(&t.span, "expected expression")),
        }
    }
}
