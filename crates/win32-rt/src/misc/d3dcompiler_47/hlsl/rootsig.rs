//! HLSL root signature DSL parser (`rootsig_1_0`, `rootsig_1_1`, and embedded
//! `[RootSignature("...")]` attributes), lowering directly to
//! `dxil_metal::root_signature::RootSignatureDesc`.

use super::lex::{tokenize, TokKind, Token};
use super::{HlslError, Span};
use dxil_metal::root_signature::{
    flags, DescriptorRange, DescriptorRangeType, RootDescriptor, RootDescriptorKind, RootParameter,
    RootParameterKind, RootSignatureDesc, RootSignatureVersion, StaticSampler,
};

pub(super) const SENTINEL_BEGIN: &str = "__ASPF_ROOTSIG_BEGIN__";
pub(super) const SENTINEL_END: &str = "__ASPF_ROOTSIG_END__";

pub(super) fn compile_standalone(
    source: &str,
    source_name: &str,
    entrypoint: &str,
    version: RootSignatureVersion,
) -> Result<Vec<u8>, HlslError> {
    let tokens = tokenize(source, source_name)?;
    let eof_span = Span { file: source_name.to_owned(), line: 1, col: 1 };
    let mut text = String::new();
    let mut found_sentinel = false;
    let mut start_span = eof_span.clone();

    if let Some(bi) = tokens
        .iter()
        .rposition(|t| matches!(&t.kind, TokKind::Ident(s) if s == SENTINEL_BEGIN))
    {
        found_sentinel = true;
        start_span = tokens[bi].span.clone();
        let mut i = bi + 1;
        let mut saw_str = false;
        while i < tokens.len() {
            match &tokens[i].kind {
                TokKind::Ident(s) if s == SENTINEL_END => break,
                TokKind::Str(s) => {
                    if !saw_str {
                        start_span = tokens[i].span.clone();
                        saw_str = true;
                    }
                    text.push_str(s);
                }
                TokKind::Eof => break,
                _ => {
                    return Err(HlslError::diag(
                        &tokens[i].span,
                        format!("root signature macro '{entrypoint}' did not expand to a string literal"),
                    ));
                }
            }
            i += 1;
        }
        if !saw_str {
            return Err(HlslError::diag(
                &start_span,
                format!("root signature macro '{entrypoint}' is empty or undefined"),
            ));
        }
    }

    if !found_sentinel {
        let mut saw_str = false;
        for t in &tokens {
            match &t.kind {
                TokKind::Str(s) => {
                    if !saw_str {
                        start_span = t.span.clone();
                        saw_str = true;
                    }
                    text.push_str(s);
                }
                TokKind::Eof => break,
                _ => {
                    return Err(HlslError::diag(
                        &t.span,
                        format!("expected root signature string literal for '{entrypoint}'"),
                    ));
                }
            }
        }
        if !saw_str {
            return Err(HlslError::diag(
                &eof_span,
                format!("root signature macro '{entrypoint}' not found"),
            ));
        }
    }

    let desc = parse_root_signature(&text, version, &start_span)?;
    Ok(desc.to_blob())
}

pub(super) fn parse_root_signature(
    text: &str,
    version: RootSignatureVersion,
    base_span: &Span,
) -> Result<RootSignatureDesc, HlslError> {
    let tokens = tokenize(text, &base_span.file)?;
    let mut p = RsParser { tokens: &tokens, pos: 0, version };
    let mut rs_flags = 0u32;
    let mut parameters = Vec::new();
    let mut static_samplers = Vec::new();
    let mut saw_flags = false;

    while !p.at(&TokKind::Eof) {
        let (kw, sp) = p.expect_ident("root signature clause")?;
        p.expect(&TokKind::LParen, "'('")?;
        if kw.eq_ignore_ascii_case("RootFlags") {
            if saw_flags {
                return Err(HlslError::diag(&sp, "duplicate RootFlags clause"));
            }
            saw_flags = true;
            rs_flags = p.parse_bitmask(parse_root_flag, "root signature flag")?;
        } else if kw.eq_ignore_ascii_case("RootConstants") {
            parameters.push(p.parse_root_constants(&sp)?);
        } else if kw.eq_ignore_ascii_case("CBV") {
            parameters.push(p.parse_root_descriptor(RootDescriptorKind::Cbv, 'b', &sp)?);
        } else if kw.eq_ignore_ascii_case("SRV") {
            parameters.push(p.parse_root_descriptor(RootDescriptorKind::Srv, 't', &sp)?);
        } else if kw.eq_ignore_ascii_case("UAV") {
            parameters.push(p.parse_root_descriptor(RootDescriptorKind::Uav, 'u', &sp)?);
        } else if kw.eq_ignore_ascii_case("DescriptorTable") {
            parameters.push(p.parse_descriptor_table(&sp)?);
        } else if kw.eq_ignore_ascii_case("StaticSampler") {
            static_samplers.push(p.parse_static_sampler(&sp)?);
        } else {
            return Err(HlslError::diag(&sp, format!("unknown root signature clause '{kw}'")));
        }
        p.expect(&TokKind::RParen, "')'")?;
        if !p.eat(&TokKind::Comma) {
            break;
        }
    }
    if !p.at(&TokKind::Eof) {
        return Err(HlslError::diag(&p.span(), "unexpected token in root signature"));
    }
    let cost: u64 = parameters
        .iter()
        .map(|param| match param.kind {
            RootParameterKind::Constants { num_32bit_values, .. } => u64::from(num_32bit_values),
            RootParameterKind::Descriptor(..) => 2,
            RootParameterKind::DescriptorTable(..) => 1,
        })
        .sum();
    if cost > 64 {
        return Err(HlslError::diag(base_span, format!("root signature exceeds 64 DWORD limit ({cost})")));
    }
    Ok(RootSignatureDesc { version, parameters, static_samplers, flags: rs_flags })
}

struct RsParser<'a> {
    tokens: &'a [Token],
    pos: usize,
    version: RootSignatureVersion,
}

impl<'a> RsParser<'a> {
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
    fn eat(&mut self, k: &TokKind) -> bool {
        if self.at(k) {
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
    fn expect_u32(&mut self) -> Result<u32, HlslError> {
        let sp = self.span();
        match self.bump().kind.clone() {
            TokKind::Int(v) if v >= 0 && v <= i64::from(u32::MAX) => Ok(v as u32),
            TokKind::Uint(v) if v <= u64::from(u32::MAX) => Ok(v as u32),
            _ => Err(HlslError::diag(&sp, "expected unsigned integer")),
        }
    }
    fn expect_f32(&mut self) -> Result<f32, HlslError> {
        let neg = self.eat(&TokKind::Minus);
        let sp = self.span();
        let v = match self.bump().kind.clone() {
            TokKind::Float(f) => f as f32,
            TokKind::Int(i) => i as f32,
            TokKind::Uint(u) => u as f32,
            TokKind::Ident(ref s) if s == "FLT_MAX" => f32::MAX,
            TokKind::Ident(ref s) if s == "FLT_MIN" => f32::MIN_POSITIVE,
            _ => return Err(HlslError::diag(&sp, "expected float literal")),
        };
        Ok(if neg { -v } else { v })
    }
    fn parse_reg(&mut self, ident: &str, want: char, span: &Span) -> Result<u32, HlslError> {
        let mut chars = ident.chars();
        let pfx = chars.next().unwrap_or('\0').to_ascii_lowercase();
        let num = chars
            .as_str()
            .parse::<u32>()
            .map_err(|_| HlslError::diag(span, format!("invalid register '{ident}'")))?;
        if pfx != want {
            return Err(HlslError::diag(span, format!("expected '{want}N' register, got '{ident}'")));
        }
        Ok(num)
    }
    fn parse_bitmask(&mut self, lookup: fn(&str) -> Option<u32>, what: &str) -> Result<u32, HlslError> {
        let mut acc = 0u32;
        if self.at(&TokKind::RParen) || self.at(&TokKind::Comma) {
            return Ok(0);
        }
        loop {
            let sp = self.span();
            let bit = match &self.peek().kind {
                TokKind::Int(0) | TokKind::Uint(0) => {
                    self.bump();
                    0
                }
                TokKind::Ident(s) => {
                    let s = s.clone();
                    self.bump();
                    lookup(&s).ok_or_else(|| HlslError::diag(&sp, format!("unknown {what} '{s}'")))?
                }
                _ => return Err(HlslError::diag(&sp, format!("expected {what}"))),
            };
            acc |= bit;
            if !self.eat(&TokKind::Pipe) {
                break;
            }
        }
        Ok(acc)
    }
    fn parse_visibility(&mut self) -> Result<u32, HlslError> {
        let sp = self.span();
        match self.bump().kind.clone() {
            TokKind::Int(v) if (0..=7).contains(&v) => Ok(v as u32),
            TokKind::Ident(s) => {
                let norm = strip_d3d(&s).to_ascii_uppercase();
                match norm.as_str() {
                    "SHADER_VISIBILITY_ALL" => Ok(0),
                    "SHADER_VISIBILITY_VERTEX" => Ok(1),
                    "SHADER_VISIBILITY_HULL" => Ok(2),
                    "SHADER_VISIBILITY_DOMAIN" => Ok(3),
                    "SHADER_VISIBILITY_GEOMETRY" => Ok(4),
                    "SHADER_VISIBILITY_PIXEL" => Ok(5),
                    "SHADER_VISIBILITY_AMPLIFICATION" => Ok(6),
                    "SHADER_VISIBILITY_MESH" => Ok(7),
                    _ => Err(HlslError::diag(&sp, format!("unknown visibility '{s}'"))),
                }
            }
            _ => Err(HlslError::diag(&sp, "expected shader visibility")),
        }
    }

    fn parse_root_constants(&mut self, span: &Span) -> Result<RootParameter, HlslError> {
        let mut reg = None;
        let mut num = None;
        let mut space = 0u32;
        let mut visibility = 0u32;
        while !self.at(&TokKind::RParen) {
            let (kw, sp) = self.expect_ident("RootConstants argument")?;
            if self.eat(&TokKind::Eq) {
                if kw.eq_ignore_ascii_case("num32BitConstants") {
                    num = Some(self.expect_u32()?);
                } else if kw.eq_ignore_ascii_case("space") {
                    space = self.expect_u32()?;
                } else if kw.eq_ignore_ascii_case("visibility") {
                    visibility = self.parse_visibility()?;
                } else {
                    return Err(HlslError::diag(&sp, format!("unknown RootConstants parameter '{kw}'")));
                }
            } else {
                reg = Some(self.parse_reg(&kw, 'b', &sp)?);
            }
            if !self.eat(&TokKind::Comma) {
                break;
            }
        }
        let shader_register = reg.ok_or_else(|| HlslError::diag(span, "RootConstants missing register bN"))?;
        let num_32bit_values = num.ok_or_else(|| HlslError::diag(span, "RootConstants missing num32BitConstants"))?;
        if num_32bit_values == 0 {
            return Err(HlslError::diag(span, "RootConstants num32BitConstants must be > 0"));
        }
        Ok(RootParameter {
            kind: RootParameterKind::Constants { shader_register, register_space: space, num_32bit_values },
            visibility,
        })
    }

    fn parse_root_descriptor(
        &mut self,
        kind: RootDescriptorKind,
        pfx: char,
        span: &Span,
    ) -> Result<RootParameter, HlslError> {
        let mut reg = None;
        let mut space = 0u32;
        let mut rflags = 0u32;
        let mut visibility = 0u32;
        while !self.at(&TokKind::RParen) {
            let (kw, sp) = self.expect_ident("root descriptor argument")?;
            if self.eat(&TokKind::Eq) {
                if kw.eq_ignore_ascii_case("space") {
                    space = self.expect_u32()?;
                } else if kw.eq_ignore_ascii_case("flags") {
                    if self.version == RootSignatureVersion::V1_0 {
                        return Err(HlslError::diag(&sp, "root descriptor flags require rootsig_1_1"));
                    }
                    rflags = self.parse_bitmask(parse_root_desc_flag, "root descriptor flag")?;
                } else if kw.eq_ignore_ascii_case("visibility") {
                    visibility = self.parse_visibility()?;
                } else {
                    return Err(HlslError::diag(&sp, format!("unknown root descriptor parameter '{kw}'")));
                }
            } else {
                reg = Some(self.parse_reg(&kw, pfx, &sp)?);
            }
            if !self.eat(&TokKind::Comma) {
                break;
            }
        }
        let shader_register = reg.ok_or_else(|| HlslError::diag(span, format!("root descriptor missing register {pfx}N")))?;
        Ok(RootParameter {
            kind: RootParameterKind::Descriptor(kind, RootDescriptor { shader_register, register_space: space, flags: rflags }),
            visibility,
        })
    }

    fn parse_descriptor_table(&mut self, span: &Span) -> Result<RootParameter, HlslError> {
        let mut ranges = Vec::new();
        let mut visibility = 0u32;
        while !self.at(&TokKind::RParen) {
            let (kw, sp) = self.expect_ident("DescriptorTable entry")?;
            if self.eat(&TokKind::Eq) {
                if kw.eq_ignore_ascii_case("visibility") {
                    visibility = self.parse_visibility()?;
                } else {
                    return Err(HlslError::diag(&sp, format!("unknown DescriptorTable parameter '{kw}'")));
                }
            } else {
                let (rt, pfx) = if kw.eq_ignore_ascii_case("SRV") {
                    (DescriptorRangeType::Srv, 't')
                } else if kw.eq_ignore_ascii_case("UAV") {
                    (DescriptorRangeType::Uav, 'u')
                } else if kw.eq_ignore_ascii_case("CBV") {
                    (DescriptorRangeType::Cbv, 'b')
                } else if kw.eq_ignore_ascii_case("Sampler") {
                    (DescriptorRangeType::Sampler, 's')
                } else {
                    return Err(HlslError::diag(&sp, format!("unknown descriptor range '{kw}'")));
                };
                self.expect(&TokKind::LParen, "'('")?;
                ranges.push(self.parse_range(rt, pfx, &sp)?);
                self.expect(&TokKind::RParen, "')'")?;
            }
            if !self.eat(&TokKind::Comma) {
                break;
            }
        }
        if ranges.is_empty() {
            return Err(HlslError::diag(span, "DescriptorTable must contain at least one range"));
        }
        Ok(RootParameter { kind: RootParameterKind::DescriptorTable(ranges), visibility })
    }

    fn parse_range(
        &mut self,
        range_type: DescriptorRangeType,
        pfx: char,
        span: &Span,
    ) -> Result<DescriptorRange, HlslError> {
        let mut base = None;
        let mut num = 1u32;
        let mut space = 0u32;
        let mut rflags = 0u32;
        let mut offset = flags::DESCRIPTOR_RANGE_OFFSET_APPEND;
        while !self.at(&TokKind::RParen) {
            let (kw, sp) = self.expect_ident("descriptor range argument")?;
            if self.eat(&TokKind::Eq) {
                if kw.eq_ignore_ascii_case("numDescriptors") {
                    if self.eat(&TokKind::Minus) {
                        let v = self.expect_u32()?;
                        if v != 1 {
                            return Err(HlslError::diag(&sp, "invalid numDescriptors"));
                        }
                        num = flags::UNBOUNDED;
                    } else if matches!(&self.peek().kind, TokKind::Ident(s) if s.eq_ignore_ascii_case("unbounded")) {
                        self.bump();
                        num = flags::UNBOUNDED;
                    } else {
                        num = self.expect_u32()?;
                    }
                } else if kw.eq_ignore_ascii_case("space") {
                    space = self.expect_u32()?;
                } else if kw.eq_ignore_ascii_case("offset") {
                    if matches!(&self.peek().kind, TokKind::Ident(s) if strip_d3d(s).eq_ignore_ascii_case("DESCRIPTOR_RANGE_OFFSET_APPEND")) {
                        self.bump();
                        offset = flags::DESCRIPTOR_RANGE_OFFSET_APPEND;
                    } else if self.eat(&TokKind::Minus) {
                        let v = self.expect_u32()?;
                        if v != 1 {
                            return Err(HlslError::diag(&sp, "invalid descriptor range offset"));
                        }
                        offset = flags::DESCRIPTOR_RANGE_OFFSET_APPEND;
                    } else {
                        offset = self.expect_u32()?;
                    }
                } else if kw.eq_ignore_ascii_case("flags") {
                    if self.version == RootSignatureVersion::V1_0 {
                        return Err(HlslError::diag(&sp, "descriptor range flags require rootsig_1_1"));
                    }
                    rflags = self.parse_bitmask(parse_range_flag, "descriptor range flag")?;
                } else {
                    return Err(HlslError::diag(&sp, format!("unknown descriptor range parameter '{kw}'")));
                }
            } else {
                base = Some(self.parse_reg(&kw, pfx, &sp)?);
            }
            if !self.eat(&TokKind::Comma) {
                break;
            }
        }
        let base_shader_register = base.ok_or_else(|| HlslError::diag(span, format!("descriptor range missing register {pfx}N")))?;
        if num == 0 {
            return Err(HlslError::diag(span, "numDescriptors must be > 0"));
        }
        Ok(DescriptorRange {
            range_type,
            num_descriptors: num,
            base_shader_register,
            register_space: space,
            flags: rflags,
            offset_in_descriptors_from_table_start: offset,
        })
    }

    fn parse_static_sampler(&mut self, span: &Span) -> Result<StaticSampler, HlslError> {
        let mut s = StaticSampler {
            filter: 0x55, // D3D12 HLSL default: FILTER_ANISOTROPIC
            max_anisotropy: 16,
            comparison_func: 4, // COMPARISON_LESS_EQUAL
            border_color: 2, // STATIC_BORDER_COLOR_OPAQUE_WHITE
            ..StaticSampler::default()
        };
        let mut reg = None;
        while !self.at(&TokKind::RParen) {
            let (kw, sp) = self.expect_ident("StaticSampler argument")?;
            if self.eat(&TokKind::Eq) {
                if kw.eq_ignore_ascii_case("filter") {
                    let (v, vsp) = self.expect_ident("sampler filter")?;
                    s.filter = parse_filter(&v).ok_or_else(|| HlslError::diag(&vsp, format!("unknown filter '{v}'")))?;
                } else if kw.eq_ignore_ascii_case("addressU") {
                    let (v, vsp) = self.expect_ident("address mode")?;
                    s.address_u = parse_address(&v).ok_or_else(|| HlslError::diag(&vsp, format!("unknown address mode '{v}'")))?;
                } else if kw.eq_ignore_ascii_case("addressV") {
                    let (v, vsp) = self.expect_ident("address mode")?;
                    s.address_v = parse_address(&v).ok_or_else(|| HlslError::diag(&vsp, format!("unknown address mode '{v}'")))?;
                } else if kw.eq_ignore_ascii_case("addressW") {
                    let (v, vsp) = self.expect_ident("address mode")?;
                    s.address_w = parse_address(&v).ok_or_else(|| HlslError::diag(&vsp, format!("unknown address mode '{v}'")))?;
                } else if kw.eq_ignore_ascii_case("mipLODBias") {
                    s.mip_lod_bias = self.expect_f32()?;
                } else if kw.eq_ignore_ascii_case("maxAnisotropy") {
                    s.max_anisotropy = self.expect_u32()?;
                } else if kw.eq_ignore_ascii_case("comparisonFunc") {
                    let (v, vsp) = self.expect_ident("comparison func")?;
                    s.comparison_func = parse_cmp(&v).ok_or_else(|| HlslError::diag(&vsp, format!("unknown comparisonFunc '{v}'")))?;
                } else if kw.eq_ignore_ascii_case("borderColor") {
                    let (v, vsp) = self.expect_ident("border color")?;
                    s.border_color = parse_border(&v).ok_or_else(|| HlslError::diag(&vsp, format!("unknown borderColor '{v}'")))?;
                } else if kw.eq_ignore_ascii_case("minLOD") {
                    s.min_lod = self.expect_f32()?;
                } else if kw.eq_ignore_ascii_case("maxLOD") {
                    s.max_lod = self.expect_f32()?;
                } else if kw.eq_ignore_ascii_case("space") {
                    s.register_space = self.expect_u32()?;
                } else if kw.eq_ignore_ascii_case("visibility") {
                    s.visibility = self.parse_visibility()?;
                } else {
                    return Err(HlslError::diag(&sp, format!("unknown StaticSampler parameter '{kw}'")));
                }
            } else {
                reg = Some(self.parse_reg(&kw, 's', &sp)?);
            }
            if !self.eat(&TokKind::Comma) {
                break;
            }
        }
        s.shader_register = reg.ok_or_else(|| HlslError::diag(span, "StaticSampler missing register sN"))?;
        Ok(s)
    }
}

fn strip_d3d(s: &str) -> &str {
    s.strip_prefix("D3D12_")
        .or_else(|| s.strip_prefix("d3d12_"))
        .unwrap_or(s)
}

fn parse_root_flag(s: &str) -> Option<u32> {
    let n = strip_d3d(s).to_ascii_uppercase();
    let n = n.strip_prefix("ROOT_SIGNATURE_FLAG_").unwrap_or(&n);
    Some(match n {
        "NONE" => 0,
        "ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT" => 0x1,
        "DENY_VERTEX_SHADER_ROOT_ACCESS" => 0x2,
        "DENY_HULL_SHADER_ROOT_ACCESS" => 0x4,
        "DENY_DOMAIN_SHADER_ROOT_ACCESS" => 0x8,
        "DENY_GEOMETRY_SHADER_ROOT_ACCESS" => 0x10,
        "DENY_PIXEL_SHADER_ROOT_ACCESS" => 0x20,
        "ALLOW_STREAM_OUTPUT" => 0x40,
        "LOCAL_ROOT_SIGNATURE" => 0x80,
        "DENY_AMPLIFICATION_SHADER_ROOT_ACCESS" => 0x100,
        "DENY_MESH_SHADER_ROOT_ACCESS" => 0x200,
        "CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED" => 0x400,
        "SAMPLER_HEAP_DIRECTLY_INDEXED" => 0x800,
        _ => return None,
    })
}

fn parse_root_desc_flag(s: &str) -> Option<u32> {
    let n = strip_d3d(s).to_ascii_uppercase();
    let n = n.strip_prefix("ROOT_DESCRIPTOR_FLAG_").unwrap_or(&n);
    Some(match n {
        "NONE" => 0,
        "DATA_VOLATILE" => 0x2,
        "DATA_STATIC_WHILE_SET_AT_EXECUTE" => 0x4,
        "DATA_STATIC" => 0x8,
        _ => return None,
    })
}

fn parse_range_flag(s: &str) -> Option<u32> {
    let n = strip_d3d(s).to_ascii_uppercase();
    let n = n.strip_prefix("DESCRIPTOR_RANGE_FLAG_").unwrap_or(&n);
    Some(match n {
        "NONE" => 0,
        "DESCRIPTORS_VOLATILE" => 0x1,
        "DATA_VOLATILE" => 0x2,
        "DATA_STATIC_WHILE_SET_AT_EXECUTE" => 0x4,
        "DATA_STATIC" => 0x8,
        "DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS" => 0x10000,
        _ => return None,
    })
}

fn parse_filter(s: &str) -> Option<u32> {
    let n = strip_d3d(s).to_ascii_uppercase();
    Some(match n.as_str() {
        "FILTER_MIN_MAG_MIP_POINT" => 0x0,
        "FILTER_MIN_MAG_POINT_MIP_LINEAR" => 0x1,
        "FILTER_MIN_POINT_MAG_LINEAR_MIP_POINT" => 0x4,
        "FILTER_MIN_POINT_MAG_MIP_LINEAR" => 0x5,
        "FILTER_MIN_LINEAR_MAG_MIP_POINT" => 0x10,
        "FILTER_MIN_LINEAR_MAG_POINT_MIP_LINEAR" => 0x11,
        "FILTER_MIN_MAG_LINEAR_MIP_POINT" => 0x14,
        "FILTER_MIN_MAG_MIP_LINEAR" => 0x15,
        "FILTER_MIN_MAG_ANISOTROPIC_MIP_POINT" => 0x54,
        "FILTER_ANISOTROPIC" => 0x55,
        "FILTER_COMPARISON_MIN_MAG_MIP_POINT" => 0x80,
        "FILTER_COMPARISON_MIN_MAG_POINT_MIP_LINEAR" => 0x81,
        "FILTER_COMPARISON_MIN_POINT_MAG_LINEAR_MIP_POINT" => 0x84,
        "FILTER_COMPARISON_MIN_POINT_MAG_MIP_LINEAR" => 0x85,
        "FILTER_COMPARISON_MIN_LINEAR_MAG_MIP_POINT" => 0x90,
        "FILTER_COMPARISON_MIN_LINEAR_MAG_POINT_MIP_LINEAR" => 0x91,
        "FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT" => 0x94,
        "FILTER_COMPARISON_MIN_MAG_MIP_LINEAR" => 0x95,
        "FILTER_COMPARISON_MIN_MAG_ANISOTROPIC_MIP_POINT" => 0xd4,
        "FILTER_COMPARISON_ANISOTROPIC" => 0xd5,
        _ => return None,
    })
}

fn parse_address(s: &str) -> Option<u32> {
    let n = strip_d3d(s).to_ascii_uppercase();
    Some(match n.as_str() {
        "TEXTURE_ADDRESS_WRAP" | "TEXTURE_ADDRESS_MODE_WRAP" => 1,
        "TEXTURE_ADDRESS_MIRROR" | "TEXTURE_ADDRESS_MODE_MIRROR" => 2,
        "TEXTURE_ADDRESS_CLAMP" | "TEXTURE_ADDRESS_MODE_CLAMP" => 3,
        "TEXTURE_ADDRESS_BORDER" | "TEXTURE_ADDRESS_MODE_BORDER" => 4,
        "TEXTURE_ADDRESS_MIRROR_ONCE" | "TEXTURE_ADDRESS_MODE_MIRROR_ONCE" => 5,
        _ => return None,
    })
}

fn parse_cmp(s: &str) -> Option<u32> {
    let n = strip_d3d(s).to_ascii_uppercase();
    Some(match n.as_str() {
        "COMPARISON_NONE" | "COMPARISON_FUNC_NONE" => 0,
        "COMPARISON_NEVER" | "COMPARISON_FUNC_NEVER" => 1,
        "COMPARISON_LESS" | "COMPARISON_FUNC_LESS" => 2,
        "COMPARISON_EQUAL" | "COMPARISON_FUNC_EQUAL" => 3,
        "COMPARISON_LESS_EQUAL" | "COMPARISON_FUNC_LESS_EQUAL" => 4,
        "COMPARISON_GREATER" | "COMPARISON_FUNC_GREATER" => 5,
        "COMPARISON_NOT_EQUAL" | "COMPARISON_FUNC_NOT_EQUAL" => 6,
        "COMPARISON_GREATER_EQUAL" | "COMPARISON_FUNC_GREATER_EQUAL" => 7,
        "COMPARISON_ALWAYS" | "COMPARISON_FUNC_ALWAYS" => 8,
        _ => return None,
    })
}

fn parse_border(s: &str) -> Option<u32> {
    let n = strip_d3d(s).to_ascii_uppercase();
    Some(match n.as_str() {
        "STATIC_BORDER_COLOR_TRANSPARENT_BLACK" => 0,
        "STATIC_BORDER_COLOR_OPAQUE_BLACK" => 1,
        "STATIC_BORDER_COLOR_OPAQUE_WHITE" => 2,
        _ => return None,
    })
}
