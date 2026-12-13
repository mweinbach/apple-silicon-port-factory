// Ported from Wine 11.23 dlls/d3dx9_36/shader.c (LGPL-2.1-or-later)
//! D3DX9 shader utilities: SM 1/2/3 bytecode inspection (`D3DXGetShaderSize`,
//! `D3DXGetShaderVersion`, `D3DXFindShaderComment`), pure-Rust SM 1/2/3
//! assembler & disassembler, `ID3DXConstantTable` CTAB parser & COM object,
//! and HLSL compilation / preprocessing wrappers via `d3dcompiler_47`.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use super::image::{read_resource_a, read_resource_w, read_win_file_a, read_win_file_w, D3DERR_INVALIDCALL, D3DXERR_INVALIDDATA};
use crate::com::{
    com_add_ref, com_release, guid, qi_helper, register_vtable_once, write_null_out, ComObj, Guid,
};
use crate::d3d12::blob::{self, IID_ID3D10Blob};
use crate::misc::d3dcompiler_47::{D3DCompile, D3DDisassemble, D3DPreprocess};
use crate::strings::from_ansi_opt;
use crate::types::{BOOL, E_FAIL, E_INVALIDARG, E_NOTIMPL, HRESULT, S_FALSE, S_OK};
use std::ffi::{c_void, CString};
use std::sync::OnceLock;

pub const IID_ID3DXBuffer: Guid = IID_ID3D10Blob;
pub const IID_ID3DXConstantTable_43: Guid = guid("ab3c758f-093e-4356-b762-4db18f1b3a01");
pub const IID_ID3DXConstantTable_LEGACY: Guid = guid("9dca3190-38b9-4fc3-92e3-39c6ddfb358b");

const D3DSIO_NOP: u32 = 0;
const D3DSIO_MOV: u32 = 1;
const D3DSIO_ADD: u32 = 2;
const D3DSIO_SUB: u32 = 3;
const D3DSIO_MAD: u32 = 4;
const D3DSIO_MUL: u32 = 5;
const D3DSIO_RCP: u32 = 6;
const D3DSIO_RSQ: u32 = 7;
const D3DSIO_DP3: u32 = 8;
const D3DSIO_DP4: u32 = 9;
const D3DSIO_MIN: u32 = 10;
const D3DSIO_MAX: u32 = 11;
const D3DSIO_SLT: u32 = 12;
const D3DSIO_SGE: u32 = 13;
const D3DSIO_EXP: u32 = 14;
const D3DSIO_LOG: u32 = 15;
const D3DSIO_LIT: u32 = 16;
const D3DSIO_DST: u32 = 17;
const D3DSIO_LRP: u32 = 18;
const D3DSIO_FRC: u32 = 19;
const D3DSIO_M4X4: u32 = 20;
const D3DSIO_M4X3: u32 = 21;
const D3DSIO_M3X4: u32 = 22;
const D3DSIO_M3X3: u32 = 23;
const D3DSIO_M3X2: u32 = 24;
const D3DSIO_CALL: u32 = 25;
const D3DSIO_RET: u32 = 28;
const D3DSIO_DCL: u32 = 31;
const D3DSIO_POW: u32 = 32;
const D3DSIO_CRS: u32 = 33;
const D3DSIO_ABS: u32 = 35;
const D3DSIO_NRM: u32 = 36;
const D3DSIO_SINCOS: u32 = 37;
const D3DSIO_REP: u32 = 38;
const D3DSIO_ENDREP: u32 = 39;
const D3DSIO_IF: u32 = 40;
const D3DSIO_ELSE: u32 = 42;
const D3DSIO_ENDIF: u32 = 43;
const D3DSIO_TEXKILL: u32 = 65;
const D3DSIO_TEX: u32 = 66;
const D3DSIO_DEF: u32 = 81;
const D3DSIO_CMP: u32 = 88;
const D3DSIO_DP2ADD: u32 = 90;
const D3DSIO_DEFB: u32 = 92;
const D3DSIO_DEFI: u32 = 93;
const D3DSIO_TEXLDL: u32 = 95;
const D3DSIO_COMMENT: u32 = 0xFFFE;
const D3DSIO_END: u32 = 0xFFFF;
const D3DSI_OPCODE_MASK: u32 = 0x0000_FFFF;
const D3DSI_INSTLENGTH_SHIFT: u32 = 24;
const D3DSI_INSTLENGTH_MASK: u32 = 0x0F00_0000;
const D3DSI_COMMENTSIZE_SHIFT: u32 = 16;
const D3DSI_COMMENTSIZE_MASK: u32 = 0x7FFF_0000;

const D3DSPR_TEMP: u32 = 0;
const D3DSPR_INPUT: u32 = 1;
const D3DSPR_CONST: u32 = 2;
const D3DSPR_ADDR: u32 = 3; // also TEXTURE in PS
const D3DSPR_RASTOUT: u32 = 4;
const D3DSPR_ATTROUT: u32 = 5;
const D3DSPR_TEXCRDOUT: u32 = 6; // OUTPUT in SM3
const D3DSPR_CONSTINT: u32 = 7;
const D3DSPR_COLOROUT: u32 = 8;
const D3DSPR_DEPTHOUT: u32 = 9;
const D3DSPR_SAMPLER: u32 = 10;
const D3DSPR_CONSTBOOL: u32 = 14;
const D3DSPR_MISCTYPE: u32 = 17;

const FOURCC_CTAB: u32 = u32::from_le_bytes(*b"CTAB");
const FOURCC_DXBC: u32 = u32::from_le_bytes(*b"DXBC");

const MAX_SHADER_DWORDS: usize = 65536;

// ============================================================================
// Bytecode Inspection: Size, Version, Comment
// ============================================================================

fn sm1_operand_count(opcode: u32, is_ps: bool, minor: u32) -> usize {
    match opcode {
        D3DSIO_NOP | D3DSIO_RET | D3DSIO_ELSE | D3DSIO_ENDIF | D3DSIO_ENDREP => 0,
        D3DSIO_TEXKILL => 1,
        D3DSIO_TEX if is_ps && minor < 4 => 1,
        D3DSIO_DCL | D3DSIO_MOV | D3DSIO_RCP | D3DSIO_RSQ | D3DSIO_EXP | D3DSIO_LOG
        | D3DSIO_LIT | D3DSIO_FRC | D3DSIO_ABS | D3DSIO_NRM | D3DSIO_TEX => 2,
        D3DSIO_ADD | D3DSIO_SUB | D3DSIO_MUL | D3DSIO_DP3 | D3DSIO_DP4 | D3DSIO_MIN
        | D3DSIO_MAX | D3DSIO_SLT | D3DSIO_SGE | D3DSIO_DST | D3DSIO_M4X4 | D3DSIO_M4X3
        | D3DSIO_M3X4 | D3DSIO_M3X3 | D3DSIO_M3X2 | D3DSIO_POW | D3DSIO_CRS | D3DSIO_TEXLDL => 3,
        D3DSIO_MAD | D3DSIO_LRP | D3DSIO_CMP | D3DSIO_DP2ADD | D3DSIO_SINCOS => 4,
        D3DSIO_DEF | D3DSIO_DEFI => 5,
        D3DSIO_DEFB => 2,
        _ => 0,
    }
}

pub unsafe fn get_shader_version(byte_code: *const u32) -> u32 {
    if byte_code.is_null() {
        return 0;
    }
    byte_code.read_unaligned()
}

pub unsafe fn get_shader_size(byte_code: *const u32) -> u32 {
    if byte_code.is_null() {
        return 0;
    }
    let first = byte_code.read_unaligned();
    if first == super::tx::TX_1 {
        return super::tx::stream_len(byte_code).map_or(0, |n| (n * 4) as u32);
    }
    if first == FOURCC_DXBC {
        return byte_code.add(6).read_unaligned();
    }
    let prefix = first >> 16;
    if prefix != 0xFFFE && prefix != 0xFFFF {
        return 0;
    }
    let is_ps = prefix == 0xFFFF;
    let major = (first >> 8) & 0xFF;
    let minor = first & 0xFF;

    let mut idx = 1usize;
    while idx < MAX_SHADER_DWORDS {
        let tok = byte_code.add(idx).read_unaligned();
        idx += 1;
        let op = tok & D3DSI_OPCODE_MASK;
        if op == D3DSIO_END {
            return (idx * 4) as u32;
        }
        if op == D3DSIO_COMMENT {
            let comment_dwords = ((tok & D3DSI_COMMENTSIZE_MASK) >> D3DSI_COMMENTSIZE_SHIFT) as usize;
            idx = idx.saturating_add(comment_dwords);
        } else if major >= 2 {
            let len = ((tok & D3DSI_INSTLENGTH_MASK) >> D3DSI_INSTLENGTH_SHIFT) as usize;
            idx = idx.saturating_add(len);
        } else {
            let mut n = sm1_operand_count(op, is_ps, minor);
            while n > 0 && idx < MAX_SHADER_DWORDS {
                let p = byte_code.add(idx).read_unaligned();
                idx += 1;
                if (p & (1 << 13)) != 0 && op != D3DSIO_DEF && op != D3DSIO_DEFI && op != D3DSIO_DEFB
                {
                    // Relative addressing token follows in SM1/2+
                    idx += 1;
                }
                n -= 1;
            }
        }
    }
    0
}

pub unsafe fn find_shader_comment(
    byte_code: *const u32,
    fourcc: u32,
    out_data: *mut *const c_void,
    out_size: *mut u32,
) -> HRESULT {
    if !out_data.is_null() {
        out_data.write_unaligned(std::ptr::null());
    }
    if !out_size.is_null() {
        out_size.write_unaligned(0);
    }
    if byte_code.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let ver = byte_code.read_unaligned();
    let prefix = ver >> 16;
    if ver == super::tx::TX_1 {
        if super::tx::stream_len(byte_code).is_err() {
            return D3DXERR_INVALIDDATA;
        }
    } else if prefix != 0xFFFE && prefix != 0xFFFF {
        return D3DERR_INVALIDCALL;
    }
    let is_ps = prefix == 0xFFFF;
    let major = (ver >> 8) & 0xFF;
    let minor = ver & 0xFF;

    let mut idx = 1usize;
    while idx < MAX_SHADER_DWORDS {
        let tok = byte_code.add(idx).read_unaligned();
        idx += 1;
        let op = tok & D3DSI_OPCODE_MASK;
        if op == D3DSIO_END {
            return S_FALSE;
        }
        if op == D3DSIO_COMMENT {
            let count = ((tok & D3DSI_COMMENTSIZE_MASK) >> D3DSI_COMMENTSIZE_SHIFT) as usize;
            if count >= 1 {
                let tag = byte_code.add(idx).read_unaligned();
                if tag == fourcc {
                    if !out_data.is_null() {
                        out_data.write_unaligned(byte_code.add(idx + 1) as *const c_void);
                    }
                    if !out_size.is_null() {
                        out_size.write_unaligned(((count - 1) * 4) as u32);
                    }
                    return S_OK;
                }
            }
            idx = idx.saturating_add(count);
        } else if major >= 2 {
            let len = ((tok & D3DSI_INSTLENGTH_MASK) >> D3DSI_INSTLENGTH_SHIFT) as usize;
            idx = idx.saturating_add(len);
        } else {
            let n = sm1_operand_count(op, is_ps, minor);
            idx = idx.saturating_add(n);
        }
    }
    S_FALSE
}

// ============================================================================
// Pure-Rust D3D9 SM 1/2/3 Assembler
// ============================================================================

fn encode_reg_type(rt: u32) -> u32 {
    ((rt & 0x7) << 28) | (((rt >> 3) & 0x3) << 11)
}

fn decode_reg_type(tok: u32) -> u32 {
    ((tok >> 28) & 0x7) | (((tok >> 11) & 0x3) << 3)
}

fn parse_register_base(name: &str, is_ps: bool, major: u32) -> Result<(u32, u32), String> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "opos" => return Ok((D3DSPR_RASTOUT, 0)),
        "ofog" => return Ok((D3DSPR_RASTOUT, 1)),
        "opts" => return Ok((D3DSPR_RASTOUT, 2)),
        "odepth" => return Ok((D3DSPR_DEPTHOUT, 0)),
        "vpos" => return Ok((D3DSPR_MISCTYPE, 0)),
        "vface" => return Ok((D3DSPR_MISCTYPE, 1)),
        _ => {}
    }
    if let Some(rest) = lower.strip_prefix("od") {
        if let Ok(n) = rest.parse::<u32>() {
            return Ok((D3DSPR_ATTROUT, n));
        }
    }
    if let Some(rest) = lower.strip_prefix("ot") {
        if let Ok(n) = rest.parse::<u32>() {
            return Ok((D3DSPR_TEXCRDOUT, n));
        }
    }
    if let Some(rest) = lower.strip_prefix("oc") {
        if let Ok(n) = rest.parse::<u32>() {
            return Ok((D3DSPR_COLOROUT, n));
        }
    }
    if let Some(rest) = lower.strip_prefix("a0") {
        if rest.is_empty() {
            return Ok((D3DSPR_ADDR, 0));
        }
    }
    let mut chars = lower.chars();
    let Some(prefix) = chars.next() else {
        return Err(format!("invalid register '{name}'"));
    };
    let rt = match prefix {
        'r' => D3DSPR_TEMP,
        'v' => D3DSPR_INPUT,
        'c' => D3DSPR_CONST,
        'a' | 't' => D3DSPR_ADDR,
        'o' => {
            if is_ps && major < 3 {
                D3DSPR_COLOROUT
            } else {
                D3DSPR_TEXCRDOUT
            }
        }
        's' => D3DSPR_SAMPLER,
        'i' => D3DSPR_CONSTINT,
        'b' => D3DSPR_CONSTBOOL,
        _ => return Err(format!("unknown register '{name}'")),
    };
    let rest = chars.as_str();
    if rest.is_empty() {
        return Err(format!("invalid register '{name}'"));
    }
    let num: u32 = rest
        .parse()
        .map_err(|_| format!("invalid register index in '{name}'"))?;
    Ok((rt, num))
}

fn parse_write_mask(mask_str: &str) -> Result<u32, String> {
    if mask_str.is_empty() {
        return Ok(0x000F_0000);
    }
    let mut bits = 0u32;
    for ch in mask_str.chars() {
        match ch.to_ascii_lowercase() {
            'x' | 'r' => bits |= 1 << 16,
            'y' | 'g' => bits |= 1 << 17,
            'z' | 'b' => bits |= 1 << 18,
            'w' | 'a' => bits |= 1 << 19,
            _ => return Err(format!("invalid write mask '.{mask_str}'")),
        }
    }
    Ok(bits)
}

fn parse_swizzle(swiz_str: &str) -> Result<u32, String> {
    if swiz_str.is_empty() {
        return Ok((0 << 16) | (1 << 18) | (2 << 20) | (3 << 22));
    }
    let mut comps = [0u32; 4];
    let mut count = 0usize;
    for ch in swiz_str.chars() {
        if count >= 4 {
            return Err(format!("swizzle too long '.{swiz_str}'"));
        }
        comps[count] = match ch.to_ascii_lowercase() {
            'x' | 'r' => 0,
            'y' | 'g' => 1,
            'z' | 'b' => 2,
            'w' | 'a' => 3,
            _ => return Err(format!("invalid swizzle '.{swiz_str}'")),
        };
        count += 1;
    }
    while count < 4 {
        comps[count] = comps[count - 1];
        count += 1;
    }
    Ok((comps[0] << 16) | (comps[1] << 18) | (comps[2] << 20) | (comps[3] << 22))
}

fn parse_dst_operand(tok: &str, is_ps: bool, major: u32, sat: bool) -> Result<u32, String> {
    let t = tok.trim();
    let (base, mask) = match t.split_once('.') {
        Some((b, m)) => (b, parse_write_mask(m)?),
        None => (t, 0x000F_0000),
    };
    let (rt, num) = parse_register_base(base, is_ps, major)?;
    let mut word = 0x8000_0000u32 | encode_reg_type(rt) | (num & 0x7FF) | mask;
    if sat {
        word |= 1 << 20; // D3DSPDM_SATURATE
    }
    Ok(word)
}

fn parse_src_operand(tok: &str, is_ps: bool, major: u32) -> Result<u32, String> {
    let mut t = tok.trim();
    let mut src_mod = 0u32;
    if let Some(rest) = t.strip_prefix('-') {
        src_mod = 1; // D3DSPSM_NEG
        t = rest.trim();
    }
    if let Some(rest) = t.strip_suffix("_abs") {
        src_mod = if src_mod == 1 { 12 } else { 11 }; // ABSNEG / ABS
        t = rest;
    }
    let (base, swiz) = match t.split_once('.') {
        Some((b, s)) => (b, parse_swizzle(s)?),
        None => (t, parse_swizzle("")?),
    };
    let (rt, num) = parse_register_base(base, is_ps, major)?;
    Ok(0x8000_0000u32 | encode_reg_type(rt) | (num & 0x7FF) | swiz | (src_mod << 24))
}

fn parse_dcl_usage(suffix: &str) -> (u32, u32) {
    let s = suffix.to_ascii_lowercase();
    let table: &[(&str, u32)] = &[
        ("positiont", 9),
        ("position", 0),
        ("blendweight", 1),
        ("blendindices", 2),
        ("normal", 3),
        ("psize", 4),
        ("texcoord", 5),
        ("tangent", 6),
        ("binormal", 7),
        ("tessfactor", 8),
        ("color", 10),
        ("fog", 11),
        ("depth", 12),
        ("sample", 13),
        ("2d", 2),
        ("cube", 3),
        ("volume", 4),
    ];
    for &(prefix, code) in table {
        if let Some(rest) = s.strip_prefix(prefix) {
            let idx = rest.parse::<u32>().unwrap_or(0);
            return (code, idx);
        }
    }
    (0, 0)
}

pub(super) fn assemble_d3d9_asm(source: &str) -> Result<Vec<u32>, String> {
    let mut words: Vec<u32> = Vec::new();
    let mut has_version = false;
    let mut is_ps = false;
    let mut major = 0u32;

    for (line_no, raw_line) in source.lines().enumerate() {
        let line = raw_line
            .split("//")
            .next()
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let mnem_raw = parts.next().unwrap_or("").trim();
        let rest = parts.next().unwrap_or("").trim();
        let mnem = mnem_raw.to_ascii_lowercase();

        // Version directive: vs_1_1, vs_2_0, vs_3_0, ps_2_0, ps_3_0, etc.
        if (mnem.starts_with("vs_") || mnem.starts_with("ps_")) && rest.is_empty() {
            let segs: Vec<&str> = mnem.split('_').collect();
            if segs.len() < 3 {
                return Err(format!("line {}: invalid shader version '{mnem_raw}'", line_no + 1));
            }
            is_ps = segs[0] == "ps";
            major = segs[1]
                .parse::<u32>()
                .map_err(|_| format!("line {}: invalid major version", line_no + 1))?;
            let minor: u32 = if segs[2] == "x" {
                1
            } else {
                segs[2]
                    .parse::<u32>()
                    .map_err(|_| format!("line {}: invalid minor version", line_no + 1))?
            };
            let prefix = if is_ps { 0xFFFF_0000 } else { 0xFFFE_0000 };
            words.push(prefix | ((major & 0xFF) << 8) | (minor & 0xFF));
            has_version = true;
            continue;
        }

        if !has_version {
            return Err(format!(
                "line {}: expected version token (vs_*/ps_*) before '{mnem_raw}'",
                line_no + 1
            ));
        }

        let operands: Vec<&str> = if rest.is_empty() {
            Vec::new()
        } else {
            rest.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect()
        };

        // dcl / dcl_<usage>
        if mnem == "dcl" || mnem.starts_with("dcl_") {
            if operands.len() != 1 {
                return Err(format!("line {}: dcl expects 1 operand", line_no + 1));
            }
            let suffix = mnem.strip_prefix("dcl_").unwrap_or("");
            let dst = parse_dst_operand(operands[0], is_ps, major, false)
                .map_err(|e| format!("line {}: {e}", line_no + 1))?;
            let rt = decode_reg_type(dst);
            let dcl_tok = if rt == D3DSPR_SAMPLER {
                let (ttype, _) = parse_dcl_usage(suffix);
                let st = if ttype == 0 { 2 } else { ttype };
                0x8000_0000 | (st << 27)
            } else {
                let (usage, idx) = parse_dcl_usage(suffix);
                0x8000_0000 | (usage & 0x1F) | ((idx & 0x0F) << 16)
            };
            let len_field = if major >= 2 { 2 << D3DSI_INSTLENGTH_SHIFT } else { 0 };
            words.push(D3DSIO_DCL | len_field);
            words.push(dcl_tok);
            words.push(dst);
            continue;
        }

        // def cN, f0, f1, f2, f3
        if mnem == "def" {
            if operands.len() != 5 {
                return Err(format!("line {}: def expects 5 operands", line_no + 1));
            }
            let dst = parse_dst_operand(operands[0], is_ps, major, false)
                .map_err(|e| format!("line {}: {e}", line_no + 1))?;
            let mut vals = [0u32; 4];
            for i in 0..4 {
                let f: f32 = operands[i + 1]
                    .trim_end_matches('f')
                    .parse()
                    .map_err(|_| format!("line {}: invalid float '{}'", line_no + 1, operands[i + 1]))?;
                vals[i] = f.to_bits();
            }
            let len_field = if major >= 2 { 5 << D3DSI_INSTLENGTH_SHIFT } else { 0 };
            words.push(D3DSIO_DEF | len_field);
            words.push(dst);
            words.extend_from_slice(&vals);
            continue;
        }

        // defi iN, v0, v1, v2, v3
        if mnem == "defi" {
            if operands.len() != 5 {
                return Err(format!("line {}: defi expects 5 operands", line_no + 1));
            }
            let dst = parse_dst_operand(operands[0], is_ps, major, false)
                .map_err(|e| format!("line {}: {e}", line_no + 1))?;
            let mut vals = [0u32; 4];
            for i in 0..4 {
                let v: i32 = operands[i + 1]
                    .parse()
                    .map_err(|_| format!("line {}: invalid int '{}'", line_no + 1, operands[i + 1]))?;
                vals[i] = v as u32;
            }
            let len_field = if major >= 2 { 5 << D3DSI_INSTLENGTH_SHIFT } else { 0 };
            words.push(D3DSIO_DEFI | len_field);
            words.push(dst);
            words.extend_from_slice(&vals);
            continue;
        }

        // defb bN, true|false
        if mnem == "defb" {
            if operands.len() != 2 {
                return Err(format!("line {}: defb expects 2 operands", line_no + 1));
            }
            let dst = parse_dst_operand(operands[0], is_ps, major, false)
                .map_err(|e| format!("line {}: {e}", line_no + 1))?;
            let v: u32 = match operands[1].to_ascii_lowercase().as_str() {
                "true" | "1" => 1,
                "false" | "0" => 0,
                _ => return Err(format!("line {}: invalid bool '{}'", line_no + 1, operands[1])),
            };
            let len_field = if major >= 2 { 2 << D3DSI_INSTLENGTH_SHIFT } else { 0 };
            words.push(D3DSIO_DEFB | len_field);
            words.push(dst);
            words.push(v);
            continue;
        }

        let (base_mnem, sat) = if let Some(b) = mnem.strip_suffix("_sat") {
            (b, true)
        } else {
            (mnem.as_str(), false)
        };

        let (opcode, has_dst) = match base_mnem {
            "nop" => (D3DSIO_NOP, false),
            "mov" => (D3DSIO_MOV, true),
            "add" => (D3DSIO_ADD, true),
            "sub" => (D3DSIO_SUB, true),
            "mad" => (D3DSIO_MAD, true),
            "mul" => (D3DSIO_MUL, true),
            "rcp" => (D3DSIO_RCP, true),
            "rsq" => (D3DSIO_RSQ, true),
            "dp3" => (D3DSIO_DP3, true),
            "dp4" => (D3DSIO_DP4, true),
            "min" => (D3DSIO_MIN, true),
            "max" => (D3DSIO_MAX, true),
            "slt" => (D3DSIO_SLT, true),
            "sge" => (D3DSIO_SGE, true),
            "exp" => (D3DSIO_EXP, true),
            "log" => (D3DSIO_LOG, true),
            "lit" => (D3DSIO_LIT, true),
            "dst" => (D3DSIO_DST, true),
            "lrp" => (D3DSIO_LRP, true),
            "frc" => (D3DSIO_FRC, true),
            "m4x4" => (D3DSIO_M4X4, true),
            "m4x3" => (D3DSIO_M4X3, true),
            "m3x4" => (D3DSIO_M3X4, true),
            "m3x3" => (D3DSIO_M3X3, true),
            "m3x2" => (D3DSIO_M3X2, true),
            "call" => (D3DSIO_CALL, false),
            "ret" => (D3DSIO_RET, false),
            "pow" => (D3DSIO_POW, true),
            "crs" => (D3DSIO_CRS, true),
            "abs" => (D3DSIO_ABS, true),
            "nrm" => (D3DSIO_NRM, true),
            "sincos" => (D3DSIO_SINCOS, true),
            "rep" => (D3DSIO_REP, false),
            "endrep" => (D3DSIO_ENDREP, false),
            "if" => (D3DSIO_IF, false),
            "else" => (D3DSIO_ELSE, false),
            "endif" => (D3DSIO_ENDIF, false),
            "texkill" => (D3DSIO_TEXKILL, true),
            "tex" | "texld" => (D3DSIO_TEX, true),
            "texldl" => (D3DSIO_TEXLDL, true),
            "cmp" => (D3DSIO_CMP, true),
            "dp2add" => (D3DSIO_DP2ADD, true),
            _ => return Err(format!("line {}: unknown opcode '{mnem_raw}'", line_no + 1)),
        };

        let mut encoded_ops = Vec::with_capacity(operands.len());
        for (i, op_str) in operands.iter().enumerate() {
            let tok = if i == 0 && has_dst {
                parse_dst_operand(op_str, is_ps, major, sat)
            } else {
                parse_src_operand(op_str, is_ps, major)
            }
            .map_err(|e| format!("line {}: {e}", line_no + 1))?;
            encoded_ops.push(tok);
        }
        let len_field = if major >= 2 {
            ((encoded_ops.len() as u32) & 0x0F) << D3DSI_INSTLENGTH_SHIFT
        } else {
            0
        };
        words.push(opcode | len_field);
        words.extend_from_slice(&encoded_ops);
    }

    if !has_version {
        return Err("missing shader version directive".to_string());
    }
    words.push(D3DSIO_END);
    Ok(words)
}

// ============================================================================
// Pure-Rust D3D9 SM 1/2/3 Disassembler
// ============================================================================

fn format_reg_name(rt: u32, num: u32, is_ps: bool, major: u32) -> String {
    match rt {
        D3DSPR_TEMP => format!("r{num}"),
        D3DSPR_INPUT => format!("v{num}"),
        D3DSPR_CONST => format!("c{num}"),
        D3DSPR_ADDR => {
            if is_ps {
                format!("t{num}")
            } else {
                format!("a{num}")
            }
        }
        D3DSPR_RASTOUT => match num {
            0 => "oPos".to_string(),
            1 => "oFog".to_string(),
            2 => "oPts".to_string(),
            _ => format!("oRast{num}"),
        },
        D3DSPR_ATTROUT => format!("oD{num}"),
        D3DSPR_TEXCRDOUT => {
            if major >= 3 {
                format!("o{num}")
            } else {
                format!("oT{num}")
            }
        }
        D3DSPR_CONSTINT => format!("i{num}"),
        D3DSPR_COLOROUT => format!("oC{num}"),
        D3DSPR_DEPTHOUT => "oDepth".to_string(),
        D3DSPR_SAMPLER => format!("s{num}"),
        D3DSPR_CONSTBOOL => format!("b{num}"),
        D3DSPR_MISCTYPE => match num {
            0 => "vPos".to_string(),
            1 => "vFace".to_string(),
            _ => format!("vMisc{num}"),
        },
        _ => format!("reg{rt}_{num}"),
    }
}

fn format_dst_token(tok: u32, is_ps: bool, major: u32) -> String {
    let rt = decode_reg_type(tok);
    let num = tok & 0x7FF;
    let mask = (tok >> 16) & 0xF;
    let mut s = format_reg_name(rt, num, is_ps, major);
    if mask != 0xF && mask != 0 {
        s.push('.');
        if (mask & 1) != 0 { s.push('x'); }
        if (mask & 2) != 0 { s.push('y'); }
        if (mask & 4) != 0 { s.push('z'); }
        if (mask & 8) != 0 { s.push('w'); }
    }
    s
}

fn format_src_token(tok: u32, is_ps: bool, major: u32) -> String {
    let rt = decode_reg_type(tok);
    let num = tok & 0x7FF;
    let src_mod = (tok >> 24) & 0xF;
    let swiz = (tok >> 16) & 0xFF;
    let base = format_reg_name(rt, num, is_ps, major);
    let mut s = String::new();
    if src_mod == 1 || src_mod == 12 {
        s.push('-');
    }
    s.push_str(&base);
    if src_mod == 11 || src_mod == 12 {
        s.push_str("_abs");
    }
    if swiz != 0xE4 {
        let chars = ['x', 'y', 'z', 'w'];
        let c = [
            chars[(swiz & 3) as usize],
            chars[((swiz >> 2) & 3) as usize],
            chars[((swiz >> 4) & 3) as usize],
            chars[((swiz >> 6) & 3) as usize],
        ];
        s.push('.');
        let mut end = 4;
        while end > 1 && c[end - 1] == c[end - 2] {
            end -= 1;
        }
        for &ch in &c[..end] {
            s.push(ch);
        }
    }
    s
}

fn opcode_name(op: u32, is_ps: bool, major: u32) -> &'static str {
    match op {
        D3DSIO_NOP => "nop",
        D3DSIO_MOV => "mov",
        D3DSIO_ADD => "add",
        D3DSIO_SUB => "sub",
        D3DSIO_MAD => "mad",
        D3DSIO_MUL => "mul",
        D3DSIO_RCP => "rcp",
        D3DSIO_RSQ => "rsq",
        D3DSIO_DP3 => "dp3",
        D3DSIO_DP4 => "dp4",
        D3DSIO_MIN => "min",
        D3DSIO_MAX => "max",
        D3DSIO_SLT => "slt",
        D3DSIO_SGE => "sge",
        D3DSIO_EXP => "exp",
        D3DSIO_LOG => "log",
        D3DSIO_LIT => "lit",
        D3DSIO_DST => "dst",
        D3DSIO_LRP => "lrp",
        D3DSIO_FRC => "frc",
        D3DSIO_M4X4 => "m4x4",
        D3DSIO_M4X3 => "m4x3",
        D3DSIO_M3X4 => "m3x4",
        D3DSIO_M3X3 => "m3x3",
        D3DSIO_M3X2 => "m3x2",
        D3DSIO_CALL => "call",
        D3DSIO_RET => "ret",
        D3DSIO_DCL => "dcl",
        D3DSIO_POW => "pow",
        D3DSIO_CRS => "crs",
        D3DSIO_ABS => "abs",
        D3DSIO_NRM => "nrm",
        D3DSIO_SINCOS => "sincos",
        D3DSIO_REP => "rep",
        D3DSIO_ENDREP => "endrep",
        D3DSIO_IF => "if",
        D3DSIO_ELSE => "else",
        D3DSIO_ENDIF => "endif",
        D3DSIO_TEXKILL => "texkill",
        D3DSIO_TEX => {
            if is_ps && major >= 2 {
                "texld"
            } else {
                "tex"
            }
        }
        D3DSIO_DEF => "def",
        D3DSIO_CMP => "cmp",
        D3DSIO_DP2ADD => "dp2add",
        D3DSIO_DEFB => "defb",
        D3DSIO_DEFI => "defi",
        D3DSIO_TEXLDL => "texldl",
        _ => "op",
    }
}

fn dcl_usage_name(usage: u32) -> &'static str {
    match usage {
        0 => "position",
        1 => "blendweight",
        2 => "blendindices",
        3 => "normal",
        4 => "psize",
        5 => "texcoord",
        6 => "tangent",
        7 => "binormal",
        8 => "tessfactor",
        9 => "positiont",
        10 => "color",
        11 => "fog",
        12 => "depth",
        13 => "sample",
        _ => "texcoord",
    }
}

pub unsafe fn disassemble_shader(
    shader: *const u32,
    _enable_color: BOOL,
    comments: *const u8,
    out_disasm: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_disasm);
    if shader.is_null() || out_disasm.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let first = shader.read_unaligned();
    if first == FOURCC_DXBC {
        let total_size = shader.add(6).read_unaligned() as usize;
        if total_size < 32 {
            return D3DXERR_INVALIDDATA;
        }
        return D3DDisassemble(shader as *const c_void, total_size, 0, comments, out_disasm);
    }

    let prefix = first >> 16;
    if prefix != 0xFFFE && prefix != 0xFFFF {
        return D3DXERR_INVALIDDATA;
    }
    let is_ps = prefix == 0xFFFF;
    let major = (first >> 8) & 0xFF;
    let minor = first & 0xFF;

    let mut out = String::new();
    if let Some(c) = from_ansi_opt(comments) {
        out.push_str(&c);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str(&format!(
        "    {}_{}_{}\n",
        if is_ps { "ps" } else { "vs" },
        major,
        minor
    ));

    let mut idx = 1usize;
    let mut inst_count = 0u32;
    while idx < MAX_SHADER_DWORDS {
        let tok = shader.add(idx).read_unaligned();
        idx += 1;
        let op = tok & D3DSI_OPCODE_MASK;
        if op == D3DSIO_END {
            break;
        }
        if op == D3DSIO_COMMENT {
            let count = ((tok & D3DSI_COMMENTSIZE_MASK) >> D3DSI_COMMENTSIZE_SHIFT) as usize;
            idx = idx.saturating_add(count);
            continue;
        }
        let n_params = if major >= 2 {
            ((tok & D3DSI_INSTLENGTH_MASK) >> D3DSI_INSTLENGTH_SHIFT) as usize
        } else {
            sm1_operand_count(op, is_ps, minor)
        };
        let mut params = Vec::with_capacity(n_params);
        for _ in 0..n_params {
            if idx >= MAX_SHADER_DWORDS {
                break;
            }
            params.push(shader.add(idx).read_unaligned());
            idx += 1;
        }
        if op == D3DSIO_DEF && params.len() >= 5 {
            let dst = format_dst_token(params[0], is_ps, major);
            let f0 = f32::from_bits(params[1]);
            let f1 = f32::from_bits(params[2]);
            let f2 = f32::from_bits(params[3]);
            let f3 = f32::from_bits(params[4]);
            out.push_str(&format!("    def {dst}, {f0}, {f1}, {f2}, {f3}\n"));
            continue;
        }
        if op == D3DSIO_DEFI && params.len() >= 5 {
            let dst = format_dst_token(params[0], is_ps, major);
            out.push_str(&format!(
                "    defi {dst}, {}, {}, {}, {}\n",
                params[1] as i32, params[2] as i32, params[3] as i32, params[4] as i32
            ));
            continue;
        }
        if op == D3DSIO_DEFB && params.len() >= 2 {
            let dst = format_dst_token(params[0], is_ps, major);
            out.push_str(&format!(
                "    defb {dst}, {}\n",
                if params[1] != 0 { "true" } else { "false" }
            ));
            continue;
        }
        if op == D3DSIO_DCL && params.len() >= 2 {
            let dcl_tok = params[0];
            let dst = params[1];
            let rt = decode_reg_type(dst);
            let reg_s = format_dst_token(dst, is_ps, major);
            if rt == D3DSPR_SAMPLER {
                let st = (dcl_tok >> 27) & 0xF;
                let sname = match st {
                    2 => "2d",
                    3 => "cube",
                    4 => "volume",
                    _ => "2d",
                };
                out.push_str(&format!("    dcl_{sname} {reg_s}\n"));
            } else {
                let usage = dcl_tok & 0x1F;
                let uidx = (dcl_tok >> 16) & 0xF;
                let uname = dcl_usage_name(usage);
                if uidx > 0 {
                    out.push_str(&format!("    dcl_{uname}{uidx} {reg_s}\n"));
                } else {
                    out.push_str(&format!("    dcl_{uname} {reg_s}\n"));
                }
            }
            continue;
        }
        inst_count += 1;
        let name = opcode_name(op, is_ps, major);
        let sat = !params.is_empty() && ((params[0] >> 20) & 1) != 0 && op != D3DSIO_IF;
        out.push_str("    ");
        out.push_str(name);
        if sat {
            out.push_str("_sat");
        }
        for (i, &p) in params.iter().enumerate() {
            if i == 0 {
                out.push(' ');
                out.push_str(&format_dst_token(p, is_ps, major));
            } else {
                out.push_str(", ");
                out.push_str(&format_src_token(p, is_ps, major));
            }
        }
        out.push('\n');
    }
    out.push_str(&format!("\n// approximately {inst_count} instruction slots used\n"));
    let mut bytes = out.into_bytes();
    bytes.push(0);
    out_disasm.write_unaligned(blob::new(bytes));
    S_OK
}

// ============================================================================
// Assemble / Compile / Preprocess wrappers
// ============================================================================

pub unsafe fn assemble_shader(
    data: *const u8,
    data_len: u32,
    defines: *const c_void,
    include: *mut c_void,
    _flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    if data.is_null() || data_len == 0 {
        return D3DERR_INVALIDCALL;
    }
    let raw = std::slice::from_raw_parts(data, data_len as usize);
    let source = if !defines.is_null() || !include.is_null() || raw.windows(8).any(|w| w == b"#define " || w == b"#include") {
        let mut pp_blob: *mut c_void = std::ptr::null_mut();
        let hr = D3DPreprocess(
            data as *const c_void,
            data_len as usize,
            std::ptr::null(),
            defines,
            include,
            &mut pp_blob,
            out_errors,
        );
        if hr < 0 || pp_blob.is_null() {
            return D3DXERR_INVALIDDATA;
        }
        let s = blob_to_string_and_release(pp_blob);
        s
    } else {
        String::from_utf8_lossy(raw).into_owned()
    };

    match assemble_d3d9_asm(&source) {
        Ok(words) => {
            let mut bytes = Vec::with_capacity(words.len() * 4);
            for w in words {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
            if !out_shader.is_null() {
                out_shader.write_unaligned(blob::new(bytes));
            }
            S_OK
        }
        Err(err) => {
            if !out_errors.is_null() {
                out_errors.write_unaligned(blob::error(&err));
            }
            D3DXERR_INVALIDDATA
        }
    }
}

unsafe fn blob_to_string_and_release(blob_ptr: *mut c_void) -> String {
    if blob_ptr.is_null() {
        return String::new();
    }
    let b = blob_ptr as *mut crate::d3d12::com::Obj<blob::Blob>;
    let bytes = (*b).inner.0.clone();
    let trimmed = match bytes.iter().position(|&c| c == 0) {
        Some(pos) => &bytes[..pos],
        None => &bytes[..],
    };
    let s = String::from_utf8_lossy(trimmed).into_owned();
    crate::com::com_call_release(blob_ptr);
    s
}

pub unsafe fn assemble_shader_from_file_a(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_a(filename) else {
        return D3DXERR_INVALIDDATA;
    };
    assemble_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        flags,
        out_shader,
        out_errors,
    )
}

pub unsafe fn assemble_shader_from_file_w(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_w(filename) else {
        return D3DXERR_INVALIDDATA;
    };
    assemble_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        flags,
        out_shader,
        out_errors,
    )
}

pub unsafe fn assemble_shader_from_resource_a(
    module: *mut c_void,
    resource: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_a(module, resource) else {
        return D3DXERR_INVALIDDATA;
    };
    assemble_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        flags,
        out_shader,
        out_errors,
    )
}

pub unsafe fn assemble_shader_from_resource_w(
    module: *mut c_void,
    resource: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_w(module, resource) else {
        return D3DXERR_INVALIDDATA;
    };
    assemble_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        flags,
        out_shader,
        out_errors,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn compile_shader(
    src_data: *const u8,
    data_len: u32,
    defines: *const c_void,
    include: *mut c_void,
    function_name: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    write_null_out(out_ctab);
    if src_data.is_null() || data_len == 0 || profile.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut local_shader: *mut c_void = std::ptr::null_mut();
    let hr = D3DCompile(
        src_data as *const c_void,
        data_len as usize,
        std::ptr::null(),
        defines,
        include,
        function_name,
        profile,
        flags,
        0,
        &mut local_shader,
        out_errors,
    );
    if hr < 0 {
        return hr;
    }
    if !out_ctab.is_null() && !local_shader.is_null() {
        let b = local_shader as *mut crate::d3d12::com::Obj<blob::Blob>;
        let ptr = (*b).inner.0.as_ptr() as *const u32;
        if (*b).inner.0.len() >= 4 {
            let _ = get_shader_constant_table_ex(ptr, 0, out_ctab);
        }
    }
    if !out_shader.is_null() {
        out_shader.write_unaligned(local_shader);
    } else if !local_shader.is_null() {
        crate::com::com_call_release(local_shader);
    }
    S_OK
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn compile_shader_from_file_a(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    write_null_out(out_ctab);
    let Ok(bytes) = read_win_file_a(filename) else {
        return D3DXERR_INVALIDDATA;
    };
    compile_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        entrypoint,
        profile,
        flags,
        out_shader,
        out_errors,
        out_ctab,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn compile_shader_from_file_w(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    write_null_out(out_ctab);
    let Ok(bytes) = read_win_file_w(filename) else {
        return D3DXERR_INVALIDDATA;
    };
    compile_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        entrypoint,
        profile,
        flags,
        out_shader,
        out_errors,
        out_ctab,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn compile_shader_from_resource_a(
    module: *mut c_void,
    resource: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    write_null_out(out_ctab);
    let Ok(bytes) = read_resource_a(module, resource) else {
        return D3DXERR_INVALIDDATA;
    };
    compile_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        entrypoint,
        profile,
        flags,
        out_shader,
        out_errors,
        out_ctab,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn compile_shader_from_resource_w(
    module: *mut c_void,
    resource: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    write_null_out(out_ctab);
    let Ok(bytes) = read_resource_w(module, resource) else {
        return D3DXERR_INVALIDDATA;
    };
    compile_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        entrypoint,
        profile,
        flags,
        out_shader,
        out_errors,
        out_ctab,
    )
}

pub unsafe fn preprocess_shader(
    data: *const u8,
    data_len: u32,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    D3DPreprocess(
        data as *const c_void,
        data_len as usize,
        std::ptr::null(),
        defines,
        include,
        out_text,
        out_errors,
    )
}

pub unsafe fn preprocess_shader_from_file_a(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_a(filename) else {
        return D3DXERR_INVALIDDATA;
    };
    preprocess_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        out_text,
        out_errors,
    )
}

pub unsafe fn preprocess_shader_from_file_w(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_w(filename) else {
        return D3DXERR_INVALIDDATA;
    };
    preprocess_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        out_text,
        out_errors,
    )
}

pub unsafe fn preprocess_shader_from_resource_a(
    module: *mut c_void,
    resource: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_a(module, resource) else {
        return D3DXERR_INVALIDDATA;
    };
    preprocess_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        out_text,
        out_errors,
    )
}

pub unsafe fn preprocess_shader_from_resource_w(
    module: *mut c_void,
    resource: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_w(module, resource) else {
        return D3DXERR_INVALIDDATA;
    };
    preprocess_shader(
        bytes.as_ptr(),
        bytes.len() as u32,
        defines,
        include,
        out_text,
        out_errors,
    )
}

// ============================================================================
// ID3DXConstantTable COM Object (CTAB parser)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DXCONSTANTTABLE_DESC {
    pub Creator: *const u8,
    pub Version: u32,
    pub Constants: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DXCONSTANT_DESC {
    pub Name: *const u8,
    pub RegisterSet: u32,
    pub RegisterIndex: u32,
    pub RegisterCount: u32,
    pub Class: u32,
    pub Type: u32,
    pub Rows: u32,
    pub Columns: u32,
    pub Elements: u32,
    pub StructMembers: u32,
    pub Bytes: u32,
    pub DefaultValue: *const c_void,
}

struct ConstantEntry {
    name: CString,
    register_set: u32,
    register_index: u32,
    register_count: u32,
    class: u32,
    ty: u32,
    rows: u32,
    columns: u32,
    elements: u32,
    struct_members: u32,
    bytes: u32,
    default_offset: Option<usize>,
}

struct ConstantTableInner {
    raw: Vec<u8>,
    creator: CString,
    version: u32,
    constants: Vec<ConstantEntry>,
}

type PConstantTable = *mut ComObj<ConstantTableInner>;

fn cstr_from_slice(buf: &[u8], off: usize) -> String {
    if off >= buf.len() {
        return String::new();
    }
    let slice = &buf[off..];
    let len = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..len]).into_owned()
}

fn rd_u16(buf: &[u8], off: usize) -> Option<u16> {
    let s = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn rd_u32(buf: &[u8], off: usize) -> Option<u32> {
    let s = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn parse_ctab(ctab: &[u8]) -> (CString, u32, Vec<ConstantEntry>) {
    if ctab.len() < 28 {
        return (CString::new("").unwrap(), 0, Vec::new());
    }
    let creator_off = rd_u32(ctab, 4).unwrap_or(0) as usize;
    let version = rd_u32(ctab, 8).unwrap_or(0);
    let count = rd_u32(ctab, 12).unwrap_or(0) as usize;
    let info_off = rd_u32(ctab, 16).unwrap_or(0) as usize;
    let creator = CString::new(cstr_from_slice(ctab, creator_off)).unwrap_or_default();

    let mut entries = Vec::with_capacity(count.min(1024));
    for i in 0..count.min(1024) {
        let Some(base) = info_off.checked_add(i * 20) else {
            break;
        };
        if base.checked_add(20).is_none_or(|end| end > ctab.len()) {
            break;
        }
        let name_off = rd_u32(ctab, base).unwrap_or(0) as usize;
        let reg_set = rd_u16(ctab, base + 4).unwrap_or(0) as u32;
        let reg_idx = rd_u16(ctab, base + 6).unwrap_or(0) as u32;
        let reg_cnt = rd_u16(ctab, base + 8).unwrap_or(0) as u32;
        let type_off = rd_u32(ctab, base + 12).unwrap_or(0) as usize;
        let def_off = rd_u32(ctab, base + 16).unwrap_or(0) as usize;

        let (class, ty, rows, cols, elems, members) =
            if type_off.checked_add(16).is_some_and(|end| end <= ctab.len()) {
                (
                    rd_u16(ctab, type_off).unwrap_or(0) as u32,
                    rd_u16(ctab, type_off + 2).unwrap_or(0) as u32,
                    rd_u16(ctab, type_off + 4).unwrap_or(0) as u32,
                    rd_u16(ctab, type_off + 6).unwrap_or(0) as u32,
                    rd_u16(ctab, type_off + 8).unwrap_or(1).max(1) as u32,
                    rd_u16(ctab, type_off + 10).unwrap_or(0) as u32,
                )
            } else {
                (0, 0, 1, 1, 1, 0)
            };
        let bytes = rows
            .saturating_mul(cols)
            .saturating_mul(elems)
            .saturating_mul(4);
        let name = CString::new(cstr_from_slice(ctab, name_off)).unwrap_or_default();
        entries.push(ConstantEntry {
            name,
            register_set: reg_set,
            register_index: reg_idx,
            register_count: reg_cnt,
            class,
            ty,
            rows,
            columns: cols,
            elements: elems,
            struct_members: members,
            bytes,
            default_offset: if def_off > 0 && def_off < ctab.len() {
                Some(def_off)
            } else {
                None
            },
        });
    }
    (creator, version, entries)
}

unsafe extern "win64" fn ctab_qi(
    this: PConstantTable,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 3] = [
        IID_ID3DXConstantTable_43,
        IID_ID3DXConstantTable_LEGACY,
        IID_ID3DXBuffer,
    ];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn ctab_get_buffer_pointer(this: PConstantTable) -> *mut c_void {
    let obj = ComObj::inner(this);
    obj.raw.as_ptr() as *mut c_void
}

unsafe extern "win64" fn ctab_get_buffer_size(this: PConstantTable) -> u32 {
    let obj = ComObj::inner(this);
    obj.raw.len() as u32
}

unsafe extern "win64" fn ctab_get_desc(
    this: PConstantTable,
    out_desc: *mut D3DXCONSTANTTABLE_DESC,
) -> HRESULT {
    if out_desc.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let obj = ComObj::inner(this);
    out_desc.write_unaligned(D3DXCONSTANTTABLE_DESC {
        Creator: obj.creator.as_ptr() as *const u8,
        Version: obj.version,
        Constants: obj.constants.len() as u32,
    });
    S_OK
}

fn handle_to_index(obj: &ConstantTableInner, handle: *const u8) -> Option<usize> {
    if handle.is_null() {
        return None;
    }
    for (i, c) in obj.constants.iter().enumerate() {
        if c.name.as_ptr() as *const u8 == handle {
            return Some(i);
        }
    }
    let name = unsafe { from_ansi_opt(handle) }?;
    let trimmed = name.trim_start_matches('$');
    obj.constants
        .iter()
        .position(|c| c.name.to_str().ok() == Some(trimmed))
}

unsafe extern "win64" fn ctab_get_constant_desc(
    this: PConstantTable,
    handle: *const u8,
    out_desc: *mut D3DXCONSTANT_DESC,
    out_count: *mut u32,
) -> HRESULT {
    let obj = ComObj::inner(this);
    let Some(idx) = handle_to_index(obj, handle) else {
        return D3DERR_INVALIDCALL;
    };
    let c = &obj.constants[idx];
    if !out_count.is_null() {
        let cap = out_count.read_unaligned();
        out_count.write_unaligned(1);
        if cap == 0 && !out_desc.is_null() {
            return S_OK;
        }
    }
    if !out_desc.is_null() {
        let def_ptr = match c.default_offset {
            Some(o) if o < obj.raw.len() => obj.raw.as_ptr().add(o) as *const c_void,
            _ => std::ptr::null(),
        };
        out_desc.write_unaligned(D3DXCONSTANT_DESC {
            Name: c.name.as_ptr() as *const u8,
            RegisterSet: c.register_set,
            RegisterIndex: c.register_index,
            RegisterCount: c.register_count,
            Class: c.class,
            Type: c.ty,
            Rows: c.rows,
            Columns: c.columns,
            Elements: c.elements,
            StructMembers: c.struct_members,
            Bytes: c.bytes,
            DefaultValue: def_ptr,
        });
    }
    S_OK
}

unsafe extern "win64" fn ctab_get_sampler_index(this: PConstantTable, handle: *const u8) -> u32 {
    let obj = ComObj::inner(this);
    let Some(idx) = handle_to_index(obj, handle) else {
        return u32::MAX;
    };
    let c = &obj.constants[idx];
    if c.register_set == 3 {
        c.register_index
    } else {
        u32::MAX
    }
}

unsafe extern "win64" fn ctab_get_constant(
    this: PConstantTable,
    parent: *const u8,
    index: u32,
) -> *const u8 {
    let obj = ComObj::inner(this);
    if !parent.is_null() {
        return std::ptr::null();
    }
    obj.constants
        .get(index as usize)
        .map(|c| c.name.as_ptr() as *const u8)
        .unwrap_or(std::ptr::null())
}

unsafe extern "win64" fn ctab_get_constant_by_name(
    this: PConstantTable,
    _parent: *const u8,
    name: *const u8,
) -> *const u8 {
    let obj = ComObj::inner(this);
    let Some(n) = from_ansi_opt(name) else {
        return std::ptr::null();
    };
    let trimmed = n.trim_start_matches('$');
    obj.constants
        .iter()
        .find(|c| c.name.to_str().ok() == Some(trimmed))
        .map(|c| c.name.as_ptr() as *const u8)
        .unwrap_or(std::ptr::null())
}

unsafe extern "win64" fn ctab_get_constant_element(
    this: PConstantTable,
    handle: *const u8,
    index: u32,
) -> *const u8 {
    let obj = ComObj::inner(this);
    let Some(idx) = handle_to_index(obj, handle) else {
        return std::ptr::null();
    };
    if index < obj.constants[idx].elements {
        obj.constants[idx].name.as_ptr() as *const u8
    } else {
        std::ptr::null()
    }
}

unsafe extern "win64" fn ctab_set_defaults(_this: *mut c_void, device: *mut c_void) -> HRESULT {
    if device.is_null() {
        return D3DERR_INVALIDCALL;
    }
    S_OK
}

unsafe extern "win64" fn ctab_set_value(
    _this: *mut c_void,
    device: *mut c_void,
    _handle: *const u8,
    _data: *const c_void,
    _bytes: u32,
) -> HRESULT {
    if device.is_null() {
        return D3DERR_INVALIDCALL;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ctab_set_bool(
    _this: *mut c_void,
    device: *mut c_void,
    _handle: *const u8,
    _val: BOOL,
) -> HRESULT {
    if device.is_null() {
        return D3DERR_INVALIDCALL;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ctab_set_array(
    _this: *mut c_void,
    device: *mut c_void,
    _handle: *const u8,
    _vals: *const c_void,
    _count: u32,
) -> HRESULT {
    if device.is_null() {
        return D3DERR_INVALIDCALL;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ctab_set_int(
    _this: *mut c_void,
    device: *mut c_void,
    _handle: *const u8,
    _val: i32,
) -> HRESULT {
    if device.is_null() {
        return D3DERR_INVALIDCALL;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ctab_set_float_impl(
    _this: *mut c_void,
    device: *mut c_void,
    _handle: *const u8,
    _val: f32,
) -> HRESULT {
    if device.is_null() {
        return D3DERR_INVALIDCALL;
    }
    E_NOTIMPL
}

crate::win64_bridge!(fn ctab_set_float_impl(*mut c_void, *mut c_void, *const u8, f32) -> HRESULT);

unsafe extern "win64" fn ctab_set_ptr(
    _this: *mut c_void,
    device: *mut c_void,
    _handle: *const u8,
    _val: *const c_void,
) -> HRESULT {
    if device.is_null() {
        return D3DERR_INVALIDCALL;
    }
    E_NOTIMPL
}

fn ctab_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 27]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ctab_qi as *const () as usize,
            com_add_ref::<ConstantTableInner> as *const () as usize,
            com_release::<ConstantTableInner> as *const () as usize,
            ctab_get_buffer_pointer as *const () as usize,
            ctab_get_buffer_size as *const () as usize,
            ctab_get_desc as *const () as usize,
            ctab_get_constant_desc as *const () as usize,
            ctab_get_sampler_index as *const () as usize,
            ctab_get_constant as *const () as usize,
            ctab_get_constant_by_name as *const () as usize,
            ctab_get_constant_element as *const () as usize,
            ctab_set_defaults as *const () as usize,
            ctab_set_value as *const () as usize,
            ctab_set_bool as *const () as usize,
            ctab_set_array as *const () as usize,          // SetBoolArray
            ctab_set_int as *const () as usize,
            ctab_set_array as *const () as usize,          // SetIntArray
            crate::bridge_entry!(ctab_set_float_impl) as usize, // SetFloat (takes f32!)
            ctab_set_array as *const () as usize,          // SetFloatArray
            ctab_set_ptr as *const () as usize,            // SetVector
            ctab_set_array as *const () as usize,          // SetVectorArray
            ctab_set_ptr as *const () as usize,            // SetMatrix
            ctab_set_array as *const () as usize,          // SetMatrixArray
            ctab_set_array as *const () as usize,          // SetMatrixPointerArray
            ctab_set_ptr as *const () as usize,            // SetMatrixTranspose
            ctab_set_array as *const () as usize,          // SetMatrixTransposeArray
            ctab_set_array as *const () as usize,          // SetMatrixTransposePointerArray
        ]
    })
}

pub unsafe fn get_shader_constant_table_ex(
    byte_code: *const u32,
    _flags: u32,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_ctab);
    if byte_code.is_null() || out_ctab.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut data_ptr: *const c_void = std::ptr::null();
    let mut data_size: u32 = 0;
    let hr = find_shader_comment(byte_code, FOURCC_CTAB, &mut data_ptr, &mut data_size);
    let raw = if hr == S_OK && !data_ptr.is_null() && data_size > 0 {
        std::slice::from_raw_parts(data_ptr as *const u8, data_size as usize).to_vec()
    } else {
        Vec::new()
    };
    let (creator, version, constants) = parse_ctab(&raw);
    let obj = ComObj::new(
        ctab_vtable(),
        ConstantTableInner {
            raw,
            creator,
            version,
            constants,
        },
    ) as *mut c_void;
    out_ctab.write_unaligned(obj);
    S_OK
}

pub unsafe fn get_shader_samplers(
    byte_code: *const u32,
    out_samplers: *mut *const u8,
    out_count: *mut u32,
) -> HRESULT {
    if !out_count.is_null() {
        out_count.write_unaligned(0);
    }
    if byte_code.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut data_ptr: *const c_void = std::ptr::null();
    let mut data_size: u32 = 0;
    let hr = find_shader_comment(byte_code, FOURCC_CTAB, &mut data_ptr, &mut data_size);
    if hr != S_OK || data_ptr.is_null() || data_size < 28 {
        return S_OK;
    }
    let raw = std::slice::from_raw_parts(data_ptr as *const u8, data_size as usize);
    let count = rd_u32(raw, 12).unwrap_or(0) as usize;
    let info_off = rd_u32(raw, 16).unwrap_or(0) as usize;
    let mut found = 0u32;
    for i in 0..count.min(256) {
        let base = info_off + i * 20;
        if base + 20 > raw.len() {
            break;
        }
        let reg_set = rd_u16(raw, base + 4).unwrap_or(0);
        if reg_set == 3 {
            let name_off = rd_u32(raw, base).unwrap_or(0) as usize;
            if !out_samplers.is_null() && name_off < raw.len() {
                let p = (data_ptr as *const u8).add(name_off);
                out_samplers.add(found as usize).write_unaligned(p);
            }
            found += 1;
        }
    }
    if !out_count.is_null() {
        out_count.write_unaligned(found);
    }
    S_OK
}

pub unsafe fn get_shader_semantics(
    byte_code: *const u32,
    out_sem: *mut [u32; 2],
    out_count: *mut u32,
    outputs: bool,
) -> HRESULT {
    if byte_code.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let ver = byte_code.read_unaligned();
    let prefix = ver >> 16;
    if prefix != 0xFFFE && prefix != 0xFFFF {
        return D3DXERR_INVALIDDATA;
    }
    let major = (ver >> 8) & 0xFF;
    let mut idx = 1usize;
    let mut sems: Vec<[u32; 2]> = Vec::new();
    while idx < MAX_SHADER_DWORDS {
        let tok = byte_code.add(idx).read_unaligned();
        idx += 1;
        let op = tok & D3DSI_OPCODE_MASK;
        if op == D3DSIO_END {
            break;
        }
        if op == D3DSIO_COMMENT {
            let count = ((tok & D3DSI_COMMENTSIZE_MASK) >> D3DSI_COMMENTSIZE_SHIFT) as usize;
            idx = idx.saturating_add(count);
            continue;
        }
        let n_params = if major >= 2 {
            ((tok & D3DSI_INSTLENGTH_MASK) >> D3DSI_INSTLENGTH_SHIFT) as usize
        } else {
            0
        };
        if op == D3DSIO_DCL && n_params >= 2 {
            let dcl_tok = byte_code.add(idx).read_unaligned();
            let dst_tok = byte_code.add(idx + 1).read_unaligned();
            let rt = decode_reg_type(dst_tok);
            let matches = if outputs {
                rt == D3DSPR_TEXCRDOUT || rt == D3DSPR_RASTOUT || rt == D3DSPR_ATTROUT
            } else {
                rt == D3DSPR_INPUT
            };
            if matches {
                let usage = dcl_tok & 0x1F;
                let uidx = (dcl_tok >> 16) & 0xF;
                sems.push([usage, uidx]);
            }
        }
        idx = idx.saturating_add(n_params);
    }
    if !out_sem.is_null() {
        for (i, s) in sems.iter().enumerate() {
            out_sem.add(i).write_unaligned(*s);
        }
    }
    if !out_count.is_null() {
        out_count.write_unaligned(sems.len() as u32);
    }
    S_OK
}

pub unsafe fn get_vertex_shader_profile(_device: *mut c_void) -> *const u8 {
    b"vs_3_0\0".as_ptr()
}

pub unsafe fn get_pixel_shader_profile(_device: *mut c_void) -> *const u8 {
    b"ps_3_0\0".as_ptr()
}

pub fn check_valid_nonnull(ptr: *const c_void) -> HRESULT {
    if ptr.is_null() {
        E_INVALIDARG
    } else {
        E_FAIL
    }
}
