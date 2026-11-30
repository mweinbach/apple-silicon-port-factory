//! Shader Model 4/5 (DXBC `SHEX`/`SHDR`, `ISGN`/`OSGN`/`OSG5`, `IFCE`) parsing,
//! Dynamic Shader Linkage (`ID3D11ClassLinkage` / `fcall` / `this`) specialization,
//! GS/HS/DS metadata extraction, and SM4/SM5 bytecode execution for Stream Output.
//!
//! All code here is pure Rust operating on DXBC bytecode slices — zero `objc2-metal`,
//! fully portable across `aarch64-apple-darwin` and `aarch64-apple-ios`.

use std::collections::{BTreeMap, HashMap};

use dxil_metal::dxbc::{self, Container, FOURCC_SHDR, FOURCC_SHEX};

// ---------------------------------------------------------------------------
// FourCC constants
// ---------------------------------------------------------------------------

pub const FOURCC_ISGN: [u8; 4] = *b"ISGN";
pub const FOURCC_ISG1: [u8; 4] = *b"ISG1";
pub const FOURCC_OSGN: [u8; 4] = *b"OSGN";
pub const FOURCC_OSG5: [u8; 4] = *b"OSG5";
pub const FOURCC_OSG1: [u8; 4] = *b"OSG1";
pub const FOURCC_PCSG: [u8; 4] = *b"PCSG";
pub const FOURCC_IFCE: [u8; 4] = *b"IFCE";

// ---------------------------------------------------------------------------
// SM4/SM5 Token Constants (D3D11 Tokenized Program Format)
// ---------------------------------------------------------------------------

pub const OP_ADD: u32 = 0x00;
pub const OP_AND: u32 = 0x01;
pub const OP_BREAK: u32 = 0x02;
pub const OP_BREAKC: u32 = 0x03;
pub const OP_CALL: u32 = 0x04;
pub const OP_CALLC: u32 = 0x05;
pub const OP_CASE: u32 = 0x06;
pub const OP_CONTINUE: u32 = 0x07;
pub const OP_CONTINUEC: u32 = 0x08;
pub const OP_CUT: u32 = 0x09;
pub const OP_DEFAULT: u32 = 0x0a;
pub const OP_DISCARD: u32 = 0x0d;
pub const OP_DIV: u32 = 0x0e;
pub const OP_DP2: u32 = 0x0f;
pub const OP_DP3: u32 = 0x10;
pub const OP_DP4: u32 = 0x11;
pub const OP_ELSE: u32 = 0x12;
pub const OP_EMIT: u32 = 0x13;
pub const OP_EMITTHENCUT: u32 = 0x14;
pub const OP_ENDIF: u32 = 0x15;
pub const OP_ENDLOOP: u32 = 0x16;
pub const OP_ENDSWITCH: u32 = 0x17;
pub const OP_EQ: u32 = 0x18;
pub const OP_EXP: u32 = 0x19;
pub const OP_FRC: u32 = 0x1a;
pub const OP_FTOI: u32 = 0x1b;
pub const OP_FTOU: u32 = 0x1c;
pub const OP_GE: u32 = 0x1d;
pub const OP_IADD: u32 = 0x1e;
pub const OP_IF: u32 = 0x1f;
pub const OP_IEQ: u32 = 0x20;
pub const OP_IGE: u32 = 0x21;
pub const OP_ILT: u32 = 0x22;
pub const OP_IMAD: u32 = 0x23;
pub const OP_IMAX: u32 = 0x24;
pub const OP_IMIN: u32 = 0x25;
pub const OP_IMUL: u32 = 0x26;
pub const OP_INE: u32 = 0x27;
pub const OP_INEG: u32 = 0x28;
pub const OP_ISHL: u32 = 0x29;
pub const OP_ISHR: u32 = 0x2a;
pub const OP_ITOF: u32 = 0x2b;
pub const OP_LABEL: u32 = 0x2c;
pub const OP_LD: u32 = 0x2d;
pub const OP_LOG: u32 = 0x2f;
pub const OP_LOOP: u32 = 0x30;
pub const OP_LT: u32 = 0x31;
pub const OP_MAD: u32 = 0x32;
pub const OP_MIN: u32 = 0x33;
pub const OP_MAX: u32 = 0x34;
pub const OP_CUSTOMDATA: u32 = 0x35;
pub const OP_MOV: u32 = 0x36;
pub const OP_MOVC: u32 = 0x37;
pub const OP_MUL: u32 = 0x38;
pub const OP_NE: u32 = 0x39;
pub const OP_NOP: u32 = 0x3a;
pub const OP_NOT: u32 = 0x3b;
pub const OP_OR: u32 = 0x3c;
pub const OP_RESINFO: u32 = 0x3d;
pub const OP_RET: u32 = 0x3e;
pub const OP_RETC: u32 = 0x3f;
pub const OP_ROUND_NE: u32 = 0x40;
pub const OP_ROUND_NI: u32 = 0x41;
pub const OP_ROUND_PI: u32 = 0x42;
pub const OP_ROUND_Z: u32 = 0x43;
pub const OP_RSQ: u32 = 0x44;
pub const OP_SAMPLE_LOD: u32 = 0x48;
pub const OP_SQRT: u32 = 0x4b;
pub const OP_SWITCH: u32 = 0x4c;
pub const OP_SINCOS: u32 = 0x4d;
pub const OP_UDIV: u32 = 0x4e;
pub const OP_ULT: u32 = 0x4f;
pub const OP_UGE: u32 = 0x50;
pub const OP_UMUL: u32 = 0x51;
pub const OP_UMAX: u32 = 0x53;
pub const OP_UMIN: u32 = 0x54;
pub const OP_USHR: u32 = 0x55;
pub const OP_UTOF: u32 = 0x56;
pub const OP_XOR: u32 = 0x57;
pub const OP_DCL_RESOURCE: u32 = 0x58;
pub const OP_DCL_CONSTANT_BUFFER: u32 = 0x59;
pub const OP_DCL_SAMPLER: u32 = 0x5a;
pub const OP_DCL_INDEX_RANGE: u32 = 0x5b;
pub const OP_DCL_OUTPUT_TOPOLOGY: u32 = 0x5c;
pub const OP_DCL_INPUT_PRIMITIVE: u32 = 0x5d;
pub const OP_DCL_VERTICES_OUT: u32 = 0x5e;
pub const OP_DCL_INPUT: u32 = 0x5f;
pub const OP_DCL_INPUT_SGV: u32 = 0x60;
pub const OP_DCL_INPUT_SIV: u32 = 0x61;
pub const OP_DCL_INPUT_PS: u32 = 0x62;
pub const OP_DCL_INPUT_PS_SGV: u32 = 0x63;
pub const OP_DCL_INPUT_PS_SIV: u32 = 0x64;
pub const OP_DCL_OUTPUT: u32 = 0x65;
pub const OP_DCL_OUTPUT_SGV: u32 = 0x66;
pub const OP_DCL_OUTPUT_SIV: u32 = 0x67;
pub const OP_DCL_TEMPS: u32 = 0x68;
pub const OP_DCL_INDEXABLE_TEMP: u32 = 0x69;
pub const OP_DCL_GLOBAL_FLAGS: u32 = 0x6a;
pub const OP_HS_DECLS: u32 = 0x71;
pub const OP_HS_CONTROL_POINT_PHASE: u32 = 0x72;
pub const OP_HS_FORK_PHASE: u32 = 0x73;
pub const OP_HS_JOIN_PHASE: u32 = 0x74;
pub const OP_EMIT_STREAM: u32 = 0x75;
pub const OP_CUT_STREAM: u32 = 0x76;
pub const OP_EMITTHENCUT_STREAM: u32 = 0x77;
pub const OP_FCALL: u32 = 0x78;
pub const OP_BUFINFO: u32 = 0x79;
pub const OP_RCP: u32 = 0x81;
pub const OP_F32TOF16: u32 = 0x82;
pub const OP_F16TOF32: u32 = 0x83;
pub const OP_COUNTBITS: u32 = 0x86;
pub const OP_FIRSTBIT_HI: u32 = 0x87;
pub const OP_FIRSTBIT_LO: u32 = 0x88;
pub const OP_FIRSTBIT_SHI: u32 = 0x89;
pub const OP_UBFE: u32 = 0x8a;
pub const OP_IBFE: u32 = 0x8b;
pub const OP_BFI: u32 = 0x8c;
pub const OP_BFREV: u32 = 0x8d;
pub const OP_SWAPC: u32 = 0x8e;
pub const OP_DCL_STREAM: u32 = 0x8f;
pub const OP_DCL_FUNCTION_BODY: u32 = 0x90;
pub const OP_DCL_FUNCTION_TABLE: u32 = 0x91;
pub const OP_DCL_INTERFACE: u32 = 0x92;
pub const OP_DCL_INPUT_CONTROL_POINT_COUNT: u32 = 0x93;
pub const OP_DCL_OUTPUT_CONTROL_POINT_COUNT: u32 = 0x94;
pub const OP_DCL_TESSELLATOR_DOMAIN: u32 = 0x95;
pub const OP_DCL_TESSELLATOR_PARTITIONING: u32 = 0x96;
pub const OP_DCL_TESSELLATOR_OUTPUT_PRIMITIVE: u32 = 0x97;
pub const OP_DCL_HS_MAX_TESSFACTOR: u32 = 0x98;
pub const OP_DCL_HS_FORK_PHASE_INSTANCE_COUNT: u32 = 0x99;
pub const OP_DCL_HS_JOIN_PHASE_INSTANCE_COUNT: u32 = 0x9a;
pub const OP_DCL_THREAD_GROUP: u32 = 0x9b;
pub const OP_DCL_UAV_TYPED: u32 = 0x9c;
pub const OP_DCL_UAV_RAW: u32 = 0x9d;
pub const OP_DCL_UAV_STRUCTURED: u32 = 0x9e;
pub const OP_DCL_TGSM_RAW: u32 = 0x9f;
pub const OP_DCL_TGSM_STRUCTURED: u32 = 0xa0;
pub const OP_DCL_RESOURCE_RAW: u32 = 0xa1;
pub const OP_DCL_RESOURCE_STRUCTURED: u32 = 0xa2;
pub const OP_LD_RAW: u32 = 0xa5;
pub const OP_LD_STRUCTURED: u32 = 0xa7;
pub const OP_DADD: u32 = 0xbf;
pub const OP_DMAX: u32 = 0xc0;
pub const OP_DMIN: u32 = 0xc1;
pub const OP_DMUL: u32 = 0xc2;
pub const OP_DEQ: u32 = 0xc3;
pub const OP_DGE: u32 = 0xc4;
pub const OP_DLT: u32 = 0xc5;
pub const OP_DNE: u32 = 0xc6;
pub const OP_DMOV: u32 = 0xc7;
pub const OP_DMOVC: u32 = 0xc8;
pub const OP_DTOF: u32 = 0xc9;
pub const OP_FTOD: u32 = 0xca;
pub const OP_DCL_GS_INSTANCES: u32 = 0xce;
pub const OP_DDIV: u32 = 0xd2;
pub const OP_DFMA: u32 = 0xd3;
pub const OP_DRCP: u32 = 0xd4;
pub const OP_MSAD: u32 = 0xd5;
pub const OP_DTOI: u32 = 0xd6;
pub const OP_DTOU: u32 = 0xd7;
pub const OP_ITOD: u32 = 0xd8;
pub const OP_UTOD: u32 = 0xd9;

// SM4/SM5 Register types
pub const RT_TEMP: u32 = 0x00;
pub const RT_INPUT: u32 = 0x01;
pub const RT_OUTPUT: u32 = 0x02;
pub const RT_INDEXABLE_TEMP: u32 = 0x03;
pub const RT_IMMCONST: u32 = 0x04;
pub const RT_IMMCONST64: u32 = 0x05;
pub const RT_SAMPLER: u32 = 0x06;
pub const RT_RESOURCE: u32 = 0x07;
pub const RT_CONSTBUFFER: u32 = 0x08;
pub const RT_IMMCONSTBUFFER: u32 = 0x09;
pub const RT_PRIMID: u32 = 0x0b;
pub const RT_NULL: u32 = 0x0d;
pub const RT_STREAM: u32 = 0x10;
pub const RT_FUNCTION_BODY: u32 = 0x11;
pub const RT_FUNCTION_POINTER: u32 = 0x13;
pub const RT_OUTPUT_CONTROL_POINT_ID: u32 = 0x16;
pub const RT_FORK_INSTANCE_ID: u32 = 0x17;
pub const RT_JOIN_INSTANCE_ID: u32 = 0x18;
pub const RT_INPUT_CONTROL_POINT: u32 = 0x19;
pub const RT_OUTPUT_CONTROL_POINT: u32 = 0x1a;
pub const RT_PATCH_CONSTANT_DATA: u32 = 0x1b;
pub const RT_DOMAIN_LOCATION: u32 = 0x1c;
pub const RT_THIS: u32 = 0x1d;
pub const RT_GS_INSTANCE_ID: u32 = 0x25;

// SM4/SM5 output topology tokens
pub const SM4_OUTPUT_PT_POINTLIST: u32 = 1;
pub const SM4_OUTPUT_PT_LINESTRIP: u32 = 3;
pub const SM4_OUTPUT_PT_TRIANGLESTRIP: u32 = 5;

// SM4/SM5 input primitive tokens
pub const SM4_INPUT_PT_POINT: u32 = 1;
pub const SM4_INPUT_PT_LINE: u32 = 2;
pub const SM4_INPUT_PT_TRIANGLE: u32 = 3;
pub const SM4_INPUT_PT_LINEADJ: u32 = 6;
pub const SM4_INPUT_PT_TRIANGLEADJ: u32 = 7;

// SM4/SM5 system-value semantic IDs (`D3D_NAME`)
pub const SV_POSITION: u32 = 1;
pub const SV_VERTEX_ID: u32 = 6;
pub const SV_PRIMITIVE_ID: u32 = 7;
pub const SV_INSTANCE_ID: u32 = 8;

const EXTENDED_BIT: u32 = 1 << 31;
const SATURATE_BIT: u32 = 1 << 13; // (0x4 << 11)
const COND_NZ_BIT: u32 = 1 << 18;

// ---------------------------------------------------------------------------
// Byte helpers
// ---------------------------------------------------------------------------

#[inline]
fn rd_u16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rd_cstr(b: &[u8], off: usize) -> Option<String> {
    if off >= b.len() {
        return None;
    }
    let tail = &b[off..];
    let end = tail.iter().position(|&c| c == 0)?;
    Some(String::from_utf8_lossy(&tail[..end]).into_owned())
}

fn bytes_to_words(b: &[u8]) -> Result<Vec<u32>, String> {
    if b.len() < 8 || (b.len() % 4) != 0 {
        return Err(format!("invalid SHEX/SHDR byte length {}", b.len()));
    }
    let mut words = Vec::with_capacity(b.len() / 4);
    for chunk in b.chunks_exact(4) {
        words.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(words)
}

fn words_to_bytes(words: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 4);
    for &w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

fn extract_shex(dxbc: &[u8]) -> Result<(Container<'_>, [u8; 4], Vec<u32>), String> {
    let container = Container::parse(dxbc).map_err(|e| format!("DXBC parse failed: {e}"))?;
    let (fourcc, slice) = if let Some(s) = container.part(FOURCC_SHEX) {
        (FOURCC_SHEX, s)
    } else if let Some(s) = container.part(FOURCC_SHDR) {
        (FOURCC_SHDR, s)
    } else {
        return Err("DXBC container has no SHEX/SHDR SM4/SM5 bytecode chunk".into());
    };
    let words = bytes_to_words(slice)?;
    Ok((container, fourcc, words))
}

// ---------------------------------------------------------------------------
// 1. DXBC Signature Parser (`ISGN` / `OSGN` / `OSG5` / `OSG1`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigElement {
    pub stream: u32,
    pub semantic_name: String,
    pub semantic_index: u32,
    pub sysval: u32,
    pub component_type: u32,
    pub register: u32,
    pub mask: u8,
    pub rw_mask: u8,
}

pub fn parse_signature_chunk(chunk: &[u8], has_stream: bool, has_min_prec: bool) -> Result<Vec<SigElement>, String> {
    if chunk.len() < 8 {
        return Err("DXBC signature chunk truncated (< 8 bytes)".into());
    }
    let count = rd_u32(chunk, 0).ok_or("sig count")? as usize;
    let elem_size = 24 + if has_stream { 4 } else { 0 } + if has_min_prec { 4 } else { 0 };
    let header_end = 8usize.checked_add(count.checked_mul(elem_size).ok_or("sig size overflow")?)
        .ok_or("sig header overflow")?;
    if header_end > chunk.len() {
        return Err(format!("DXBC signature chunk truncated: need {header_end}B, have {}B", chunk.len()));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let mut base = 8 + i * elem_size;
        let stream = if has_stream {
            let s = rd_u32(chunk, base).ok_or("sig stream")?;
            base += 4;
            s
        } else {
            0
        };
        let name_off = rd_u32(chunk, base).ok_or("sig name_off")? as usize;
        let semantic_index = rd_u32(chunk, base + 4).ok_or("sig sem_idx")?;
        let sysval = rd_u32(chunk, base + 8).ok_or("sig sysval")?;
        let component_type = rd_u32(chunk, base + 12).ok_or("sig comp_ty")?;
        let register = rd_u32(chunk, base + 16).ok_or("sig reg")?;
        let mask = chunk[base + 20];
        let rw_mask = chunk[base + 21];
        let semantic_name = rd_cstr(chunk, name_off)
            .ok_or_else(|| format!("DXBC signature element[{i}] invalid name offset {name_off}"))?;
        out.push(SigElement {
            stream,
            semantic_name,
            semantic_index,
            sysval,
            component_type,
            register,
            mask,
            rw_mask,
        });
    }
    Ok(out)
}

pub fn parse_output_signature(dxbc: &[u8]) -> Result<Vec<SigElement>, String> {
    let c = Container::parse(dxbc).map_err(|e| format!("DXBC parse failed: {e}"))?;
    if let Some(ch) = c.part(FOURCC_OSG1) {
        parse_signature_chunk(ch, true, true)
    } else if let Some(ch) = c.part(FOURCC_OSG5) {
        parse_signature_chunk(ch, true, false)
    } else if let Some(ch) = c.part(FOURCC_OSGN) {
        parse_signature_chunk(ch, false, false)
    } else {
        Ok(Vec::new())
    }
}

pub fn parse_input_signature(dxbc: &[u8]) -> Result<Vec<SigElement>, String> {
    let c = Container::parse(dxbc).map_err(|e| format!("DXBC parse failed: {e}"))?;
    if let Some(ch) = c.part(FOURCC_ISG1) {
        parse_signature_chunk(ch, true, true)
    } else if let Some(ch) = c.part(FOURCC_ISGN) {
        parse_signature_chunk(ch, false, false)
    } else {
        Ok(Vec::new())
    }
}

// ---------------------------------------------------------------------------
// 2. GS Metadata Parser (used by PIPELINE_STATISTICS + Stream Output)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GsMetadata {
    pub instance_count: u32,
    pub max_output_vertices: u32,
    pub input_primitive: u32,
    pub output_topology: u32,
    pub stream_topologies: [u32; 4],
}

impl Default for GsMetadata {
    fn default() -> Self {
        Self {
            instance_count: 1,
            max_output_vertices: 0,
            input_primitive: 0,
            output_topology: 0,
            stream_topologies: [0; 4],
        }
    }
}

pub fn parse_gs_metadata(dxbc: &[u8]) -> GsMetadata {
    let mut meta = GsMetadata::default();
    let Ok((_, _, words)) = extract_shex(dxbc) else {
        return meta;
    };
    let mut idx = 2usize;
    let total = (words[1] as usize).min(words.len());
    let mut cur_stream = 0usize;
    while idx < total {
        let tok = words[idx];
        let op = tok & 0xff;
        let len = decode_insn_len(&words, idx, total);
        if len == 0 || idx + len > total {
            break;
        }
        match op {
            OP_DCL_GS_INSTANCES if len >= 2 => {
                meta.instance_count = words[idx + 1].max(1);
            }
            OP_DCL_VERTICES_OUT if len >= 2 => {
                meta.max_output_vertices = words[idx + 1];
            }
            OP_DCL_INPUT_PRIMITIVE => {
                meta.input_primitive = (tok >> 11) & 0x3f;
            }
            OP_DCL_STREAM if len >= 3 => {
                // Operand m<N>: words[idx+1] is operand token, words[idx+2] is stream index.
                let s = words[idx + 2] as usize;
                if s < 4 {
                    cur_stream = s;
                }
            }
            OP_DCL_OUTPUT_TOPOLOGY => {
                let topo = (tok >> 11) & 0x3f;
                if cur_stream == 0 {
                    meta.output_topology = topo;
                }
                if cur_stream < 4 {
                    meta.stream_topologies[cur_stream] = topo;
                }
            }
            _ => {}
        }
        idx += len;
    }
    meta
}

fn decode_insn_len(words: &[u32], idx: usize, total: usize) -> usize {
    if idx >= total {
        return 0;
    }
    let tok = words[idx];
    let op = tok & 0xff;
    if op == OP_CUSTOMDATA {
        if idx + 1 >= total {
            return 0;
        }
        words[idx + 1] as usize
    } else {
        let l = ((tok >> 24) & 0x7f) as usize;
        if l != 0 {
            l
        } else if idx + 1 < total {
            words[idx + 1] as usize
        } else {
            0
        }
    }
}

// ---------------------------------------------------------------------------
// 3. DXBC `IFCE` Chunk Parser (Dynamic Shader Linkage Metadata)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfceClassType {
    pub id: u16,
    pub name: String,
    pub cb_stride: u16,
    pub texture_count: u16,
    pub sampler_count: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfceClassInstance {
    pub name: String,
    pub type_id: u16,
    pub type_name: String,
    pub constant_buffer: u16,
    pub constant_buffer_offset: u16,
    pub texture: u16,
    pub sampler: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfceInterfaceSlot {
    pub start_slot: u32,
    pub slot_span: u32,
    pub type_ids: Vec<u16>,
    pub table_ids: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfceMetadata {
    pub interface_slot_count: u32,
    pub class_types: Vec<IfceClassType>,
    pub class_instances: Vec<IfceClassInstance>,
    pub interface_slots: Vec<IfceInterfaceSlot>,
}

impl IfceMetadata {
    pub fn find_type_by_name(&self, name: &str) -> Option<&IfceClassType> {
        self.class_types.iter().find(|t| t.name == name)
    }

    pub fn find_slot_record(&self, slot: u32) -> Option<&IfceInterfaceSlot> {
        self.interface_slots
            .iter()
            .find(|r| slot >= r.start_slot && slot < r.start_slot.saturating_add(r.slot_span))
    }
}

/// Parse the DXBC `IFCE` chunk if present. Returns `Ok(None)` if the shader has no `IFCE` chunk.
pub fn parse_ifce(dxbc: &[u8]) -> Result<Option<IfceMetadata>, String> {
    let c = Container::parse(dxbc).map_err(|e| format!("DXBC parse failed: {e}"))?;
    let Some(ch) = c.part(FOURCC_IFCE) else {
        return Ok(None);
    };
    parse_ifce_chunk(ch).map(Some)
}

pub fn parse_ifce_chunk(ch: &[u8]) -> Result<IfceMetadata, String> {
    if ch.len() < 28 {
        return Err(format!("IFCE chunk truncated ({}B < 28B header)", ch.len()));
    }
    let class_instance_count = rd_u32(ch, 0).ok_or("IFCE class_instance_count")? as usize;
    let class_type_count = rd_u32(ch, 4).ok_or("IFCE class_type_count")? as usize;
    let slot_record_count = rd_u32(ch, 8).ok_or("IFCE slot_record_count")? as usize;
    let interface_slot_count = rd_u32(ch, 12).ok_or("IFCE interface_slot_count")?;
    let _reserved = rd_u32(ch, 16).ok_or("IFCE reserved")?;
    let class_type_offset = rd_u32(ch, 20).ok_or("IFCE class_type_offset")? as usize;
    let interface_slot_offset = rd_u32(ch, 24).ok_or("IFCE interface_slot_offset")? as usize;

    // Validate all table bounds BEFORE calling Vec::with_capacity so malformed guest DXBC
    // returns an error instead of aborting with OOM.
    if interface_slot_count > 256 {
        return Err(format!("IFCE interface_slot_count {interface_slot_count} exceeds SM5 limit"));
    }
    let class_types_bytes = class_type_count
        .checked_mul(12)
        .ok_or("IFCE class_type_count overflow")?;
    let class_inst_offset = class_type_offset
        .checked_add(class_types_bytes)
        .ok_or("IFCE class_type_offset overflow")?;
    if class_inst_offset > ch.len() {
        return Err(format!(
            "IFCE ClassType table ({class_type_count} entries at +{class_type_offset}) exceeds chunk size {}",
            ch.len()
        ));
    }
    let class_inst_bytes = class_instance_count
        .checked_mul(16)
        .ok_or("IFCE class_instance_count overflow")?;
    let class_inst_end = class_inst_offset
        .checked_add(class_inst_bytes)
        .ok_or("IFCE class_instance_offset overflow")?;
    if class_inst_end > ch.len() {
        return Err(format!(
            "IFCE ClassInstance table ({class_instance_count} entries at +{class_inst_offset}) exceeds chunk size {}",
            ch.len()
        ));
    }
    let slot_records_bytes = slot_record_count
        .checked_mul(16)
        .ok_or("IFCE slot_record_count overflow")?;
    let slot_records_end = interface_slot_offset
        .checked_add(slot_records_bytes)
        .ok_or("IFCE interface_slot_offset overflow")?;
    if slot_records_end > ch.len() {
        return Err(format!(
            "IFCE InterfaceSlot table ({slot_record_count} entries at +{interface_slot_offset}) exceeds chunk size {}",
            ch.len()
        ));
    }

    let mut cur = class_type_offset;
    let mut class_types = Vec::with_capacity(class_type_count);
    for i in 0..class_type_count {
        let name_off = rd_u32(ch, cur).ok_or("ClassType name_off")? as usize;
        let id = rd_u16(ch, cur + 4).ok_or("ClassType id")?;
        let cb_stride = rd_u16(ch, cur + 6).ok_or("ClassType cb_stride")?;
        let texture_count = rd_u16(ch, cur + 8).ok_or("ClassType texture")?;
        let sampler_count = rd_u16(ch, cur + 10).ok_or("ClassType sampler")?;
        let name = rd_cstr(ch, name_off)
            .ok_or_else(|| format!("IFCE ClassType[{i}] invalid name offset {name_off}"))?;
        class_types.push(IfceClassType { id, name, cb_stride, texture_count, sampler_count });
        cur += 12;
    }

    let mut class_instances = Vec::with_capacity(class_instance_count);
    for i in 0..class_instance_count {
        let name_off = rd_u32(ch, cur).ok_or("ClassInstance name_off")? as usize;
        let type_id = rd_u16(ch, cur + 4).ok_or("ClassInstance type_id")?;
        let _unknown = rd_u16(ch, cur + 6).ok_or("ClassInstance unknown")?;
        let constant_buffer = rd_u16(ch, cur + 8).ok_or("ClassInstance cb")?;
        let constant_buffer_offset = rd_u16(ch, cur + 10).ok_or("ClassInstance cb_off")?;
        let texture = rd_u16(ch, cur + 12).ok_or("ClassInstance texture")?;
        let sampler = rd_u16(ch, cur + 14).ok_or("ClassInstance sampler")?;
        let name = rd_cstr(ch, name_off)
            .ok_or_else(|| format!("IFCE ClassInstance[{i}] invalid name offset {name_off}"))?;
        let type_name = class_types
            .iter()
            .find(|t| t.id == type_id)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        class_instances.push(IfceClassInstance {
            name,
            type_id,
            type_name,
            constant_buffer,
            constant_buffer_offset,
            texture,
            sampler,
        });
        cur += 16;
    }

    let mut interface_slots = Vec::with_capacity(slot_record_count);
    let mut start_slot = 0u32;
    let mut scur = interface_slot_offset;
    for i in 0..slot_record_count {
        let slot_span = rd_u32(ch, scur).ok_or("InterfaceSlot slot_span")?;
        let count = rd_u32(ch, scur + 4).ok_or("InterfaceSlot count")? as usize;
        let type_ids_off = rd_u32(ch, scur + 8).ok_or("InterfaceSlot type_ids_off")? as usize;
        let table_ids_off = rd_u32(ch, scur + 12).ok_or("InterfaceSlot table_ids_off")? as usize;
        let tid_end = count
            .checked_mul(2)
            .and_then(|n| type_ids_off.checked_add(n))
            .ok_or_else(|| format!("IFCE InterfaceSlot[{i}] type_ids overflow"))?;
        if tid_end > ch.len() {
            return Err(format!("IFCE InterfaceSlot[{i}] type_ids ({count} entries at +{type_ids_off}) out of bounds"));
        }
        let tbl_end = count
            .checked_mul(4)
            .and_then(|n| table_ids_off.checked_add(n))
            .ok_or_else(|| format!("IFCE InterfaceSlot[{i}] table_ids overflow"))?;
        if tbl_end > ch.len() {
            return Err(format!("IFCE InterfaceSlot[{i}] table_ids ({count} entries at +{table_ids_off}) out of bounds"));
        }
        let mut type_ids = Vec::with_capacity(count);
        for j in 0..count {
            let tid = rd_u16(ch, type_ids_off + j * 2)
                .ok_or_else(|| format!("IFCE InterfaceSlot[{i}] type_id[{j}] out of bounds"))?;
            type_ids.push(tid);
        }
        let mut table_ids = Vec::with_capacity(count);
        for j in 0..count {
            let tbl = rd_u32(ch, table_ids_off + j * 4)
                .ok_or_else(|| format!("IFCE InterfaceSlot[{i}] table_id[{j}] out of bounds"))?;
            table_ids.push(tbl);
        }
        interface_slots.push(IfceInterfaceSlot { start_slot, slot_span, type_ids, table_ids });
        start_slot = start_slot.saturating_add(slot_span);
        scur += 16;
    }

    Ok(IfceMetadata { interface_slot_count, class_types, class_instances, interface_slots })
}

// ---------------------------------------------------------------------------
// 4. SM5 Operand Codec (exact round-trip for Specialization + VM execution)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegIndex {
    Imm(u32),
    Rel { offset: Option<u32>, addr: Box<Operand> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operand {
    pub token: u32,
    pub ext_tokens: Vec<u32>,
    pub reg_type: u32,
    pub order: u32,
    pub indices: Vec<RegIndex>,
    pub imm_u32: Vec<u32>,
}

impl Operand {
    #[inline]
    pub fn dim(&self) -> u32 {
        self.token & 0x3
    }

    #[inline]
    pub fn swizzle_mode(&self) -> u32 {
        (self.token >> 2) & 0x3
    }

    #[inline]
    pub fn write_mask(&self) -> u8 {
        match self.dim() {
            0 => 0,
            1 => 1,
            2 => match self.swizzle_mode() {
                0 => ((self.token >> 4) & 0xf) as u8,
                _ => 0xf,
            },
            _ => 0xf,
        }
    }

    #[inline]
    pub fn swizzle_4(&self) -> [u8; 4] {
        match self.dim() {
            0 | 1 => [0, 0, 0, 0],
            2 => match self.swizzle_mode() {
                0 => [0, 1, 2, 3],
                1 => {
                    let s = (self.token >> 4) & 0xff;
                    [(s & 3) as u8, ((s >> 2) & 3) as u8, ((s >> 4) & 3) as u8, ((s >> 6) & 3) as u8]
                }
                2 => {
                    let c = ((self.token >> 4) & 3) as u8;
                    [c, c, c, c]
                }
                _ => [0, 1, 2, 3],
            },
            _ => [0, 1, 2, 3],
        }
    }

    #[inline]
    pub fn src_modifier(&self) -> u32 {
        for &e in &self.ext_tokens {
            if (e & 0x3f) == 1 {
                return (e >> 6) & 0xff;
            }
        }
        0
    }

    pub fn imm_scalar(v: u32) -> Self {
        Self {
            token: (RT_IMMCONST << 12) | 1, // dim = 1 (scalar)
            ext_tokens: Vec::new(),
            reg_type: RT_IMMCONST,
            order: 0,
            indices: Vec::new(),
            imm_u32: vec![v],
        }
    }

    pub fn imm_vec4(v: [u32; 4]) -> Self {
        Self {
            token: (RT_IMMCONST << 12) | 2, // dim = 2 (vec4), swizzle_mode = 0
            ext_tokens: Vec::new(),
            reg_type: RT_IMMCONST,
            order: 0,
            indices: Vec::new(),
            imm_u32: v.to_vec(),
        }
    }

    pub fn decode(words: &[u32], pos: &mut usize) -> Result<Self, String> {
        if *pos >= words.len() {
            return Err("SM5 operand truncated".into());
        }
        let token = words[*pos];
        *pos += 1;

        let mut ext_tokens = Vec::new();
        let mut has_ext = (token & EXTENDED_BIT) != 0;
        while has_ext {
            if *pos >= words.len() {
                return Err("SM5 extended operand truncated".into());
            }
            let e = words[*pos];
            *pos += 1;
            has_ext = (e & EXTENDED_BIT) != 0;
            ext_tokens.push(e);
        }

        let reg_type = (token >> 12) & 0xff;
        let order = (token >> 20) & 0x3;
        let mut indices = Vec::with_capacity(order as usize);
        for d in 0..order {
            let shift = 22 + d * 3;
            let addr_mode = (token >> shift) & 0x7;
            // 0 = IMM32, 1 = IMM64 (unsupported), 2 = RELATIVE, 3 = IMM32_PLUS_RELATIVE
            match addr_mode {
                0 => {
                    if *pos >= words.len() {
                        return Err("SM5 immediate register index truncated".into());
                    }
                    let imm = words[*pos];
                    *pos += 1;
                    indices.push(RegIndex::Imm(imm));
                }
                2 => {
                    let sub = Self::decode(words, pos)?;
                    indices.push(RegIndex::Rel { offset: None, addr: Box::new(sub) });
                }
                3 => {
                    if *pos >= words.len() {
                        return Err("SM5 relative+offset index truncated".into());
                    }
                    let imm = words[*pos];
                    *pos += 1;
                    let sub = Self::decode(words, pos)?;
                    indices.push(RegIndex::Rel { offset: Some(imm), addr: Box::new(sub) });
                }
                other => {
                    return Err(format!("unsupported SM5 operand addressing mode {other}"));
                }
            }
        }

        let mut imm_u32 = Vec::new();
        if reg_type == RT_IMMCONST || reg_type == RT_IMMCONST64 {
            let dim = token & 0x3;
            let count = match dim {
                1 => if reg_type == RT_IMMCONST64 { 2 } else { 1 },
                2 => 4,
                _ => 0,
            };
            if *pos + count > words.len() {
                return Err("SM5 immediate constant truncated".into());
            }
            imm_u32.extend_from_slice(&words[*pos..*pos + count]);
            *pos += count;
        }

        Ok(Self { token, ext_tokens, reg_type, order, indices, imm_u32 })
    }

    pub fn encode(&self, out: &mut Vec<u32>) {
        // Recompute addressing mode bits in `token` from `indices` so rewritten operands stay exact.
        let mut tok = self.token & !(0x7u32 << 22) & !(0x7u32 << 25) & !(0x7u32 << 28);
        tok = (tok & !(0x3u32 << 20)) | ((self.indices.len() as u32 & 0x3) << 20);
        tok = (tok & !(0xffu32 << 12)) | ((self.reg_type & 0xff) << 12);
        if self.ext_tokens.is_empty() {
            tok &= !EXTENDED_BIT;
        } else {
            tok |= EXTENDED_BIT;
        }
        for (d, idx) in self.indices.iter().enumerate() {
            let mode = match idx {
                RegIndex::Imm(_) => 0u32,
                RegIndex::Rel { offset: None, .. } => 2u32,
                RegIndex::Rel { offset: Some(_), .. } => 3u32,
            };
            tok |= mode << (22 + d * 3);
        }
        out.push(tok);
        for (i, &e) in self.ext_tokens.iter().enumerate() {
            let e_fixed = if i + 1 < self.ext_tokens.len() {
                e | EXTENDED_BIT
            } else {
                e & !EXTENDED_BIT
            };
            out.push(e_fixed);
        }
        for idx in &self.indices {
            match idx {
                RegIndex::Imm(v) => out.push(*v),
                RegIndex::Rel { offset: None, addr } => addr.encode(out),
                RegIndex::Rel { offset: Some(off), addr } => {
                    out.push(*off);
                    addr.encode(out);
                }
            }
        }
        for &v in &self.imm_u32 {
            out.push(v);
        }
    }
}

/// Number of destination operands for executable (non-declaration) SM4/SM5 opcodes.
fn opcode_dst_count(op: u32) -> usize {
    match op {
        OP_IMUL | OP_UMUL | OP_UDIV | OP_SINCOS | OP_SWAPC => 2,
        OP_BREAK | OP_BREAKC | OP_CALL | OP_CALLC | OP_CASE | OP_CONTINUE | OP_CONTINUEC
        | OP_CUT | OP_CUT_STREAM | OP_DEFAULT | OP_DISCARD | OP_ELSE | OP_EMIT | OP_EMIT_STREAM
        | OP_EMITTHENCUT | OP_EMITTHENCUT_STREAM | OP_ENDIF | OP_ENDLOOP | OP_ENDSWITCH
        | OP_FCALL | OP_IF | OP_LABEL | OP_LOOP | OP_NOP | OP_RET | OP_RETC | OP_SWITCH => 0,
        _ => 1,
    }
}

fn is_declaration_opcode(op: u32) -> bool {
    matches!(
        op,
        OP_CUSTOMDATA
            | OP_DCL_RESOURCE
            | OP_DCL_CONSTANT_BUFFER
            | OP_DCL_SAMPLER
            | OP_DCL_INDEX_RANGE
            | OP_DCL_OUTPUT_TOPOLOGY
            | OP_DCL_INPUT_PRIMITIVE
            | OP_DCL_VERTICES_OUT
            | OP_DCL_INPUT
            | OP_DCL_INPUT_SGV
            | OP_DCL_INPUT_SIV
            | OP_DCL_INPUT_PS
            | OP_DCL_INPUT_PS_SGV
            | OP_DCL_INPUT_PS_SIV
            | OP_DCL_OUTPUT
            | OP_DCL_OUTPUT_SGV
            | OP_DCL_OUTPUT_SIV
            | OP_DCL_TEMPS
            | OP_DCL_INDEXABLE_TEMP
            | OP_DCL_GLOBAL_FLAGS
            | OP_HS_DECLS
            | OP_HS_CONTROL_POINT_PHASE
            | OP_HS_FORK_PHASE
            | OP_HS_JOIN_PHASE
            | OP_DCL_STREAM
            | OP_DCL_FUNCTION_BODY
            | OP_DCL_FUNCTION_TABLE
            | OP_DCL_INTERFACE
            | OP_DCL_INPUT_CONTROL_POINT_COUNT
            | OP_DCL_OUTPUT_CONTROL_POINT_COUNT
            | OP_DCL_TESSELLATOR_DOMAIN
            | OP_DCL_TESSELLATOR_PARTITIONING
            | OP_DCL_TESSELLATOR_OUTPUT_PRIMITIVE
            | OP_DCL_HS_MAX_TESSFACTOR
            | OP_DCL_HS_FORK_PHASE_INSTANCE_COUNT
            | OP_DCL_HS_JOIN_PHASE_INSTANCE_COUNT
            | OP_DCL_THREAD_GROUP
            | OP_DCL_UAV_TYPED
            | OP_DCL_UAV_RAW
            | OP_DCL_UAV_STRUCTURED
            | OP_DCL_TGSM_RAW
            | OP_DCL_TGSM_STRUCTURED
            | OP_DCL_RESOURCE_RAW
            | OP_DCL_RESOURCE_STRUCTURED
            | OP_DCL_GS_INSTANCES
    )
}

#[derive(Clone, Debug)]
struct DecodedInsn {
    op: u32,
    opcode_token: u32,
    ext_tokens: Vec<u32>,
    raw_words: Vec<u32>,
    operands: Vec<Operand>,
}

fn decode_shex_instructions(words: &[u32]) -> Result<Vec<DecodedInsn>, String> {
    if words.len() < 2 {
        return Err("SHEX too short".into());
    }
    let total = (words[1] as usize).min(words.len());
    let mut idx = 2usize;
    let mut out = Vec::new();
    while idx < total {
        let tok = words[idx];
        let op = tok & 0xff;
        let len = decode_insn_len(words, idx, total);
        if len == 0 || idx + len > total {
            return Err(format!("SM5 instruction at dword {idx} has invalid length {len} (total {total})"));
        }
        let slice = &words[idx..idx + len];
        let mut ext_tokens = Vec::new();
        let mut operands = Vec::new();
        if !is_declaration_opcode(op) && op != OP_FCALL {
            let mut pos = 1usize;
            let mut has_ext = (tok & EXTENDED_BIT) != 0;
            while has_ext && pos < slice.len() {
                let e = slice[pos];
                pos += 1;
                has_ext = (e & EXTENDED_BIT) != 0;
                ext_tokens.push(e);
            }
            while pos < slice.len() {
                operands.push(Operand::decode(slice, &mut pos)?);
            }
        }
        out.push(DecodedInsn {
            op,
            opcode_token: tok,
            ext_tokens,
            raw_words: slice.to_vec(),
            operands,
        });
        idx += len;
    }
    Ok(out)
}

fn encode_insn(opcode_token: u32, ext_tokens: &[u32], operands: &[Operand]) -> Vec<u32> {
    let mut body = Vec::new();
    for (i, &e) in ext_tokens.iter().enumerate() {
        let ef = if i + 1 < ext_tokens.len() { e | EXTENDED_BIT } else { e & !EXTENDED_BIT };
        body.push(ef);
    }
    for o in operands {
        o.encode(&mut body);
    }
    let total_len = (1 + body.len()) as u32;
    let mut tok = (opcode_token & !(0x7fu32 << 24)) | ((total_len & 0x7f) << 24);
    if ext_tokens.is_empty() {
        tok &= !EXTENDED_BIT;
    } else {
        tok |= EXTENDED_BIT;
    }
    let mut out = Vec::with_capacity(total_len as usize);
    out.push(tok);
    out.extend_from_slice(&body);
    out
}

// ---------------------------------------------------------------------------
// 5. SM5 Dynamic Shader Linkage Specialization (`IFCE` + `fcall` + `this`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BoundClassInstance {
    pub type_name: String,
    pub cb_slot: u32,
    pub cb_vec_offset: u32,
    pub base_texture: u32,
    pub base_sampler: u32,
}

#[derive(Clone, Debug)]
struct CbDeclInfo {
    size: u32,
    dynamic_indexed: bool,
}

/// Specialize a dynamically-linked SM5 shader (carrying an `IFCE` chunk and `fcall`/`this`)
/// into pure standard SM 5.0 DXBC bytecode for the concrete bound `ID3D11ClassInstance` array.
///
/// Rewrites every `fcall fp<slot>[idx][call_site]` by inlining the resolved `fb<id>` body,
/// substituting `this[0].xyzw` with `(cb_slot, cb_vec_offset, base_texture, base_sampler)`,
/// constant-folding dynamic `cb[r+k][r+m]` / `t[r+k]` / `s[r+k]` indexing into static SM5.0
/// bindings, stripping linkage declarations and `IFCE`, and rebuilding a checksummed DXBC container.
pub fn specialize_linked_sm5(
    dxbc: &[u8],
    ifce: &IfceMetadata,
    bound: &[Option<BoundClassInstance>],
) -> Result<Vec<u8>, String> {
    if ifce.interface_slot_count == 0 {
        return Ok(dxbc.to_vec());
    }
    if ifce.interface_slot_count > 256 {
        return Err(format!(
            "SM5 IFCE interface_slot_count {} exceeds limit",
            ifce.interface_slot_count
        ));
    }
    if bound.len() < ifce.interface_slot_count as usize {
        return Err(format!(
            "dynamic shader linkage requires {} ID3D11ClassInstance slot(s), only {} bound",
            ifce.interface_slot_count,
            bound.len()
        ));
    }

    // 1. Resolve every interface slot `0..interface_slot_count` -> `(table_id, BoundClassInstance)`.
    let mut slot_bindings: Vec<(u32, BoundClassInstance)> =
        Vec::with_capacity(ifce.interface_slot_count as usize);
    for slot in 0..ifce.interface_slot_count {
        let rec = ifce
            .find_slot_record(slot)
            .ok_or_else(|| format!("IFCE missing InterfaceSlot record covering slot {slot}"))?;
        let inst = bound
            .get(slot as usize)
            .and_then(|o| o.as_ref())
            .ok_or_else(|| {
                format!(
                    "dynamic shader linkage requires ID3D11ClassInstance at interface slot {slot} (need {})",
                    ifce.interface_slot_count
                )
            })?;
        let ty = ifce.find_type_by_name(&inst.type_name).ok_or_else(|| {
            format!(
                "bound ID3D11ClassInstance type {:?} at slot {slot} does not exist in shader IFCE",
                inst.type_name
            )
        })?;
        let pos = rec.type_ids.iter().position(|&tid| tid == ty.id).ok_or_else(|| {
            format!(
                "bound ID3D11ClassInstance type {:?} (id={}) is not valid for interface slot {slot}",
                inst.type_name, ty.id
            )
        })?;
        let table_id = rec.table_ids[pos];
        slot_bindings.push((table_id, inst.clone()));
    }

    // 2. Decode SHEX instructions and separate declarations, main body, and `label fb#` function bodies.
    let (container, shex_fourcc, words) = extract_shex(dxbc)?;
    let insns = decode_shex_instructions(&words)?;

    let mut function_tables: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut fp_to_start_slot: HashMap<u32, (u32, u32)> = HashMap::new(); // fp_idx -> (start_slot, array_size)
    let mut next_fp_start_slot = 0u32;
    let mut existing_cbs: BTreeMap<u32, CbDeclInfo> = BTreeMap::new();
    let mut max_temps: u32 = 0;
    let mut decls: Vec<Vec<u32>> = Vec::new();
    let mut main_insns: Vec<DecodedInsn> = Vec::new();
    let mut fn_bodies: HashMap<u32, Vec<DecodedInsn>> = HashMap::new();
    let mut cur_fb: Option<u32> = None;

    for insn in insns {
        if let Some(fb_id) = cur_fb {
            if insn.op == OP_LABEL {
                let next_fb = extract_label_id(&insn)?;
                cur_fb = Some(next_fb);
                fn_bodies.entry(next_fb).or_default();
                continue;
            }
            fn_bodies.entry(fb_id).or_default().push(insn);
            continue;
        }
        match insn.op {
            OP_DCL_FUNCTION_BODY => {
                // Stripped in specialized shader.
            }
            OP_DCL_FUNCTION_TABLE => {
                // Layout: [opcode, table_id, count, fb_0, fb_1, ...]
                // (or if extended length: [opcode, ext_len, table_id, count, fb_0, ...])
                let base = if ((insn.opcode_token >> 24) & 0x7f) == 0 { 2 } else { 1 };
                if insn.raw_words.len() < base + 2 {
                    return Err("malformed dcl_function_table".into());
                }
                let table_id = insn.raw_words[base];
                let count = insn.raw_words[base + 1] as usize;
                let end = base
                    .checked_add(2)
                    .and_then(|n| n.checked_add(count))
                    .ok_or("dcl_function_table count overflow")?;
                if end > insn.raw_words.len() {
                    return Err(format!(
                        "dcl_function_table ft{table_id} declares {count} bodies but only {} dwords remain",
                        insn.raw_words.len().saturating_sub(base + 2)
                    ));
                }
                let mut bodies = Vec::with_capacity(count);
                for j in 0..count {
                    bodies.push(insn.raw_words[base + 2 + j]);
                }
                function_tables.insert(table_id, bodies);
            }
            OP_DCL_INTERFACE => {
                // Layout: [opcode, (ext_len?), fp_id, body_count, (array_size<<16)|table_count, ft_0, ...]
                let base = if ((insn.opcode_token >> 24) & 0x7f) == 0 { 2 } else { 1 };
                if insn.raw_words.len() < base + 3 {
                    return Err("malformed dcl_interface".into());
                }
                let fp_id = insn.raw_words[base];
                let array_size = (insn.raw_words[base + 2] >> 16).max(1);
                fp_to_start_slot.insert(fp_id, (next_fp_start_slot, array_size));
                next_fp_start_slot = next_fp_start_slot.saturating_add(array_size);
            }
            OP_DCL_TEMPS => {
                if insn.raw_words.len() < 2 {
                    return Err("malformed dcl_temps".into());
                }
                let tc = insn.raw_words[1];
                if tc > 4096 {
                    return Err(format!("SM5 dcl_temps {tc} exceeds SM5 limit (4096)"));
                }
                max_temps = max_temps.max(tc);
            }
            OP_DCL_CONSTANT_BUFFER => {
                // Track declared CBs so we can ensure specialized `cb<slot>[size]` fits.
                let mut p = 1usize;
                if let Ok(opnd) = Operand::decode(&insn.raw_words, &mut p) {
                    if opnd.indices.len() >= 2 {
                        if let (RegIndex::Imm(slot), RegIndex::Imm(size)) = (&opnd.indices[0], &opnd.indices[1]) {
                            let dyn_idx = ((insn.opcode_token >> 11) & 1) != 0;
                            existing_cbs.insert(*slot, CbDeclInfo { size: *size, dynamic_indexed: dyn_idx });
                            continue; // We re-emit CB declarations after specializing all fcalls.
                        }
                    }
                }
                decls.push(insn.raw_words);
            }
            OP_LABEL => {
                let fb_id = extract_label_id(&insn)?;
                cur_fb = Some(fb_id);
                fn_bodies.entry(fb_id).or_default();
            }
            op if is_declaration_opcode(op) => {
                decls.push(insn.raw_words);
            }
            _ => {
                main_insns.push(insn);
            }
        }
    }

    // 3. Inline all `fcall` instructions in main body.
    let mut needed_cbs = existing_cbs;
    let mut specialized_body: Vec<Vec<u32>> = Vec::with_capacity(main_insns.len() * 2);
    let mut ctx = SpecializeCtx {
        slot_bindings: &slot_bindings,
        function_tables: &function_tables,
        fp_to_start_slot: &fp_to_start_slot,
        fn_bodies: &fn_bodies,
        needed_cbs: &mut needed_cbs,
        max_temps: &mut max_temps,
    };

    for insn in &main_insns {
        if insn.op == OP_FCALL {
            emit_specialized_fcall(insn, &mut ctx, &mut specialized_body, 0)?;
        } else {
            specialized_body.push(insn.raw_words.clone());
        }
    }

    // 4. Rebuild SHEX token stream: header + global flags + CB decls + other decls + updated dcl_temps + body.
    let mut new_words = Vec::with_capacity(words.len() + 64);
    new_words.push(words[0]); // version token
    new_words.push(0);        // dword length placeholder

    // Emit global flags first (must precede other declarations in SM5), then CB decls, then rest.
    let mut global_flags_emitted = false;
    for d in &decls {
        if !d.is_empty() && (d[0] & 0xff) == OP_DCL_GLOBAL_FLAGS {
            new_words.extend_from_slice(d);
            global_flags_emitted = true;
        }
    }
    for (&slot, info) in &needed_cbs {
        // dcl_constantbuffer cb<slot>[size], immediateIndexed (0) or dynamicIndexed (1)
        let flag = if info.dynamic_indexed { 1u32 << 11 } else { 0u32 };
        let op_tok = (4u32 << 24) | flag | OP_DCL_CONSTANT_BUFFER;
        let opnd_tok = (2u32 << 20) | (RT_CONSTBUFFER << 12) | (0xe4u32 << 4) | (1u32 << 2) | 2u32;
        new_words.push(op_tok);
        new_words.push(opnd_tok);
        new_words.push(slot);
        new_words.push(info.size.max(1));
    }
    for d in &decls {
        if global_flags_emitted && !d.is_empty() && (d[0] & 0xff) == OP_DCL_GLOBAL_FLAGS {
            continue;
        }
        new_words.extend_from_slice(d);
    }
    if max_temps > 0 {
        new_words.push((2u32 << 24) | OP_DCL_TEMPS);
        new_words.push(max_temps);
    }
    for ins in &specialized_body {
        new_words.extend_from_slice(ins);
    }
    new_words[1] = new_words.len() as u32;
    let new_shex = words_to_bytes(&new_words);

    // 5. Rebuild DXBC container preserving all chunks except replacing SHEX/SHDR and removing IFCE.
    let mut parts: Vec<([u8; 4], &[u8])> = Vec::with_capacity(container.parts.len());
    for part in &container.parts {
        if part.fourcc == FOURCC_IFCE {
            continue;
        }
        if part.fourcc == shex_fourcc {
            parts.push((shex_fourcc, &new_shex));
        } else {
            parts.push((part.fourcc, part.data));
        }
    }
    Ok(dxbc::build_container(&parts))
}

fn extract_label_id(insn: &DecodedInsn) -> Result<u32, String> {
    if let Some(opnd) = insn.operands.first() {
        if let Some(RegIndex::Imm(id)) = opnd.indices.first() {
            return Ok(*id);
        }
    }
    Err("malformed SM5 label instruction".into())
}

struct SpecializeCtx<'a> {
    slot_bindings: &'a [(u32, BoundClassInstance)],
    function_tables: &'a HashMap<u32, Vec<u32>>,
    fp_to_start_slot: &'a HashMap<u32, (u32, u32)>,
    fn_bodies: &'a HashMap<u32, Vec<DecodedInsn>>,
    needed_cbs: &'a mut BTreeMap<u32, CbDeclInfo>,
    max_temps: &'a mut u32,
}

fn emit_specialized_fcall(
    insn: &DecodedInsn,
    ctx: &mut SpecializeCtx<'_>,
    out: &mut Vec<Vec<u32>>,
    depth: usize,
) -> Result<(), String> {
    if depth >= 8 {
        return Err("SM5 fcall recursion depth exceeded".into());
    }
    // fcall encoding (from tpf.c shader_sm5_read_fcall):
    //   raw_words[0] = opcode_token (OP_FCALL)
    //   raw_words[1] = call_site (method index within function table)
    //   raw_words[2..] = fp<fp_id>[array_idx] operand
    if insn.raw_words.len() < 4 {
        return Err("malformed SM5 fcall instruction".into());
    }
    let call_site = insn.raw_words[1] as usize;
    let mut pos = 2usize;
    let fp_opnd = Operand::decode(&insn.raw_words, &mut pos)?;
    if fp_opnd.reg_type != RT_FUNCTION_POINTER || fp_opnd.indices.is_empty() {
        return Err(format!("SM5 fcall target is not an fp# operand (type={:#x})", fp_opnd.reg_type));
    }
    let fp_id = match fp_opnd.indices[0] {
        RegIndex::Imm(id) => id,
        _ => return Err("SM5 fcall fp# id must be immediate".into()),
    };
    let (start_slot, array_size) = ctx
        .fp_to_start_slot
        .get(&fp_id)
        .copied()
        .unwrap_or((fp_id, 1));

    let array_idx = fp_opnd.indices.get(1).cloned().unwrap_or(RegIndex::Imm(0));
    match array_idx {
        RegIndex::Imm(elem) => {
            if elem >= array_size {
                return Err(format!(
                    "SM5 fcall fp{fp_id}[{elem}] out of bounds (array_size={array_size})"
                ));
            }
            let slot = start_slot.saturating_add(elem) as usize;
            inline_slot_method(slot, call_site, ctx, out, depth + 1)
        }
        RegIndex::Rel { offset, addr } => {
            // Dynamic array indexing into an interface array: emit standard SM5 switch/case/break/endswitch.
            // Clamp upper bound to `array_size - base` so `base + i` never exceeds `fp#[0..array_size)`.
            let base = offset.unwrap_or(0);
            let switch_ins = encode_insn(OP_SWITCH, &[], &[*addr]);
            out.push(switch_ins);
            for i in 0..array_size.saturating_sub(base) {
                let case_ins = encode_insn(OP_CASE, &[], &[Operand::imm_scalar(i)]);
                out.push(case_ins);
                let slot = start_slot.saturating_add(base).saturating_add(i) as usize;
                inline_slot_method(slot, call_site, ctx, out, depth + 1)?;
                out.push(vec![(1u32 << 24) | OP_BREAK]);
            }
            out.push(vec![(1u32 << 24) | OP_ENDSWITCH]);
            Ok(())
        }
    }
}

fn temp_scalar_write_opnd(reg: u32) -> Operand {
    Operand {
        token: (1u32 << 20) | (RT_TEMP << 12) | (0x1u32 << 4) | 2u32, // r<reg>.x write mask
        ext_tokens: Vec::new(),
        reg_type: RT_TEMP,
        order: 1,
        indices: vec![RegIndex::Imm(reg)],
        imm_u32: Vec::new(),
    }
}

fn temp_scalar_read_opnd(reg: u32) -> Operand {
    Operand {
        token: (1u32 << 20) | (RT_TEMP << 12) | (2u32 << 2) | 2u32, // r<reg>.x select1
        ext_tokens: Vec::new(),
        reg_type: RT_TEMP,
        order: 1,
        indices: vec![RegIndex::Imm(reg)],
        imm_u32: Vec::new(),
    }
}

fn intersect_const_maps(
    a: &HashMap<(u32, u8), u32>,
    b: &HashMap<(u32, u8), u32>,
) -> HashMap<(u32, u8), u32> {
    let mut out = HashMap::with_capacity(a.len().min(b.len()));
    for (&k, &va) in a {
        if b.get(&k) == Some(&va) {
            out.insert(k, va);
        }
    }
    out
}

/// Pre-scan instructions from `loop_idx + 1` to its matching `OP_ENDLOOP` and invalidate ONLY
/// temp register components written inside the loop body, preserving loop-invariant `this[0]`
/// constants hoisted into the function prologue.
fn invalidate_loop_modified_regs(
    slice: &[DecodedInsn],
    loop_idx: usize,
    const_regs: &mut HashMap<(u32, u8), u32>,
) {
    let mut depth = 1usize;
    for ins in &slice[loop_idx + 1..] {
        match ins.op {
            OP_LOOP => depth += 1,
            OP_ENDLOOP => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            OP_FCALL | OP_CALL | OP_CALLC => {
                // Conservative: nested calls inside a loop may overwrite any temp.
                const_regs.clear();
                return;
            }
            _ => {
                let dst_n = opcode_dst_count(ins.op).min(ins.operands.len());
                for dst in &ins.operands[..dst_n] {
                    if dst.reg_type == RT_TEMP {
                        if let Some(RegIndex::Imm(reg)) = dst.indices.first() {
                            let mask = dst.write_mask();
                            for c in 0..4u8 {
                                if (mask & (1 << c)) != 0 {
                                    const_regs.remove(&(*reg, c));
                                }
                            }
                        } else {
                            const_regs.clear();
                            return;
                        }
                    }
                }
            }
        }
    }
}

fn inline_slot_method(
    slot: usize,
    call_site: usize,
    ctx: &mut SpecializeCtx<'_>,
    out: &mut Vec<Vec<u32>>,
    depth: usize,
) -> Result<(), String> {
    let (table_id, bound_inst) = ctx
        .slot_bindings
        .get(slot)
        .ok_or_else(|| format!("SM5 fcall interface slot {slot} out of bounds"))?;
    let bodies = ctx
        .function_tables
        .get(table_id)
        .ok_or_else(|| format!("SM5 function table ft{table_id} not declared"))?;
    let fb_id = *bodies
        .get(call_site)
        .ok_or_else(|| format!("SM5 fcall call_site {call_site} out of bounds for ft{table_id}"))?;
    let body = ctx
        .fn_bodies
        .get(&fb_id)
        .ok_or_else(|| format!("SM5 function body fb{fb_id} not found"))?;

    // Trim trailing `ret` (normal function return) and scan for interior `ret`/`retc`
    // (including whether any occurs inside a nested `loop` or `switch`).
    let effective_len = if body.last().is_some_and(|i| i.op == OP_RET) {
        body.len() - 1
    } else {
        body.len()
    };
    let slice = &body[..effective_len];
    let mut has_interior_ret = false;
    let mut has_nested_ret = false;
    {
        let mut ls_depth = 0usize;
        for ins in slice {
            match ins.op {
                OP_LOOP | OP_SWITCH => ls_depth += 1,
                OP_ENDLOOP | OP_ENDSWITCH => ls_depth = ls_depth.saturating_sub(1),
                OP_RET | OP_RETC => {
                    has_interior_ret = true;
                    if ls_depth > 0 {
                        has_nested_ret = true;
                    }
                }
                _ => {}
            }
        }
    }

    let ret_flag_reg = if has_nested_ret {
        let reg = *ctx.max_temps;
        if reg >= 4096 {
            return Err(
                "SM5 specialization cannot allocate nested-return scratch temp: dcl_temps would exceed SM5 limit (4096)"
                    .into(),
            );
        }
        *ctx.max_temps = reg + 1;
        Some(reg)
    } else {
        None
    };

    if has_interior_ret {
        out.push(vec![(1u32 << 24) | OP_LOOP]);
        if let Some(flag_reg) = ret_flag_reg {
            out.push(encode_insn(
                OP_MOV,
                &[],
                &[temp_scalar_write_opnd(flag_reg), Operand::imm_scalar(0)],
            ));
        }
    }

    // Structured control-flow-aware constant propagation for temp registers (`r<reg>.<comp>`),
    // preserving prologue `this[0]` values across `if/else/endif`, `switch/case/endswitch`,
    // and `loop/endloop` while still invalidating modified registers at joins and loop headers.
    enum ConstCfFrame {
        If {
            pre: HashMap<(u32, u8), u32>,
            then_end: Option<HashMap<(u32, u8), u32>>,
            terminated_then: bool,
        },
        Switch {
            pre: HashMap<(u32, u8), u32>,
            case_ends: Vec<HashMap<(u32, u8), u32>>,
            has_default: bool,
            in_case: bool,
        },
        Loop {
            invariants: HashMap<(u32, u8), u32>,
        },
    }

    let mut const_regs: HashMap<(u32, u8), u32> = HashMap::new();
    let mut cf_stack: Vec<ConstCfFrame> = Vec::new();
    let mut loop_switch_depth = 0usize;
    let mut prev_terminated = false;
    let this_vals = [
        bound_inst.cb_slot,
        bound_inst.cb_vec_offset,
        bound_inst.base_texture,
        bound_inst.base_sampler,
    ];

    for (idx, ins) in slice.iter().enumerate() {
        if ins.op == OP_FCALL {
            const_regs.clear();
            emit_specialized_fcall(ins, ctx, out, depth)?;
            prev_terminated = false;
            continue;
        }
        if ins.op == OP_RET {
            if let Some(flag_reg) = ret_flag_reg.filter(|_| loop_switch_depth > 0) {
                out.push(encode_insn(
                    OP_MOV,
                    &[],
                    &[temp_scalar_write_opnd(flag_reg), Operand::imm_scalar(1)],
                ));
            }
            out.push(vec![(1u32 << 24) | OP_BREAK]);
            prev_terminated = true;
            continue;
        }
        if ins.op == OP_RETC {
            let mut ops = ins.operands.clone();
            for o in &mut ops {
                rewrite_operand_this(o, this_vals, &const_regs, ctx.needed_cbs)?;
            }
            if let Some(flag_reg) = ret_flag_reg.filter(|_| loop_switch_depth > 0) {
                // Lower nested `retc_<nz/z> cond` to `if_<nz/z> cond; mov r<flag>.x, l(1); break; endif`.
                let if_tok = (ins.opcode_token & COND_NZ_BIT) | OP_IF;
                out.push(encode_insn(if_tok, &ins.ext_tokens, &ops));
                out.push(encode_insn(
                    OP_MOV,
                    &[],
                    &[temp_scalar_write_opnd(flag_reg), Operand::imm_scalar(1)],
                ));
                out.push(vec![(1u32 << 24) | OP_BREAK]);
                out.push(vec![(1u32 << 24) | OP_ENDIF]);
            } else {
                // Flat early return inside the outer method wrapper loop: `breakc_<nz/z> cond`.
                let breakc_tok = (ins.opcode_token & !0xff) | OP_BREAKC;
                out.push(encode_insn(breakc_tok, &ins.ext_tokens, &ops));
            }
            prev_terminated = false;
            continue;
        }

        // Rewrite source/destination operands BEFORE updating cf_stack so `if`/`switch`/`breakc`
        // conditions observe the current pre-branch constants.
        let dst_n = opcode_dst_count(ins.op);
        let mut ops = ins.operands.clone();
        for (i, o) in ops.iter_mut().enumerate() {
            if i >= dst_n {
                rewrite_operand_this(o, this_vals, &const_regs, ctx.needed_cbs)?;
            } else {
                rewrite_indices_const(o, &const_regs);
            }
        }

        // Handle structured control flow transitions for `const_regs` and nested-return unwinding.
        match ins.op {
            OP_IF => {
                cf_stack.push(ConstCfFrame::If {
                    pre: const_regs.clone(),
                    then_end: None,
                    terminated_then: false,
                });
                prev_terminated = false;
            }
            OP_ELSE => {
                if let Some(ConstCfFrame::If { pre, then_end, terminated_then }) = cf_stack.last_mut() {
                    *then_end = Some(const_regs.clone());
                    *terminated_then = prev_terminated;
                    const_regs = pre.clone();
                } else {
                    const_regs.clear();
                }
                prev_terminated = false;
            }
            OP_ENDIF => {
                match cf_stack.pop() {
                    Some(ConstCfFrame::If { pre, then_end, terminated_then }) => {
                        const_regs = match then_end {
                            Some(te) => {
                                if terminated_then && !prev_terminated {
                                    const_regs
                                } else if !terminated_then && prev_terminated {
                                    te
                                } else {
                                    intersect_const_maps(&te, &const_regs)
                                }
                            }
                            None => {
                                if prev_terminated {
                                    pre
                                } else {
                                    intersect_const_maps(&pre, &const_regs)
                                }
                            }
                        };
                    }
                    _ => const_regs.clear(),
                }
                prev_terminated = false;
            }
            OP_LOOP => {
                invalidate_loop_modified_regs(slice, idx, &mut const_regs);
                cf_stack.push(ConstCfFrame::Loop { invariants: const_regs.clone() });
                loop_switch_depth += 1;
                prev_terminated = false;
            }
            OP_ENDLOOP => {
                match cf_stack.pop() {
                    Some(ConstCfFrame::Loop { invariants }) => const_regs = invariants,
                    _ => const_regs.clear(),
                }
                loop_switch_depth = loop_switch_depth.saturating_sub(1);
                prev_terminated = false;
            }
            OP_SWITCH => {
                cf_stack.push(ConstCfFrame::Switch {
                    pre: const_regs.clone(),
                    case_ends: Vec::new(),
                    has_default: false,
                    in_case: false,
                });
                loop_switch_depth += 1;
                prev_terminated = false;
            }
            OP_CASE | OP_DEFAULT => {
                if let Some(ConstCfFrame::Switch { pre, has_default, in_case, .. }) = cf_stack.last_mut() {
                    if ins.op == OP_DEFAULT {
                        *has_default = true;
                    }
                    if *in_case {
                        if prev_terminated {
                            const_regs = pre.clone();
                        } else {
                            const_regs = intersect_const_maps(pre, &const_regs);
                        }
                    } else {
                        const_regs = pre.clone();
                        *in_case = true;
                    }
                } else {
                    const_regs.clear();
                }
                prev_terminated = false;
            }
            OP_ENDSWITCH => {
                match cf_stack.pop() {
                    Some(ConstCfFrame::Switch { pre, mut case_ends, has_default, in_case }) => {
                        if in_case && !prev_terminated {
                            case_ends.push(const_regs);
                        }
                        if !has_default {
                            case_ends.push(pre.clone());
                        }
                        const_regs = if let Some(first) = case_ends.first() {
                            let mut acc = first.clone();
                            for m in &case_ends[1..] {
                                acc = intersect_const_maps(&acc, m);
                            }
                            acc
                        } else {
                            pre
                        };
                    }
                    _ => const_regs.clear(),
                }
                loop_switch_depth = loop_switch_depth.saturating_sub(1);
                prev_terminated = false;
            }
            OP_BREAK | OP_BREAKC => {
                // If breaking out of a `switch`, record this exit path's constants.
                for frame in cf_stack.iter_mut().rev() {
                    match frame {
                        ConstCfFrame::Switch { case_ends, .. } => {
                            case_ends.push(const_regs.clone());
                            break;
                        }
                        ConstCfFrame::Loop { .. } => break,
                        ConstCfFrame::If { .. } => {}
                    }
                }
                prev_terminated = ins.op == OP_BREAK;
            }
            OP_CONTINUE => {
                prev_terminated = true;
            }
            OP_CALL | OP_CALLC => {
                const_regs.clear();
                prev_terminated = false;
            }
            _ => {
                update_const_regs(ins.op, &ops, dst_n, &mut const_regs);
                prev_terminated = false;
            }
        }

        out.push(encode_insn(ins.opcode_token, &ins.ext_tokens, &ops));

        // Propagate nested `ret`/`retc` out of every enclosing `loop`/`switch` all the way to the
        // outer method wrapper `loop`.
        if matches!(ins.op, OP_ENDLOOP | OP_ENDSWITCH) {
            if let Some(flag_reg) = ret_flag_reg {
                out.push(encode_insn(
                    COND_NZ_BIT | OP_BREAKC,
                    &[],
                    &[temp_scalar_read_opnd(flag_reg)],
                ));
            }
        }
    }

    if has_interior_ret {
        out.push(vec![(1u32 << 24) | OP_BREAK]);
        out.push(vec![(1u32 << 24) | OP_ENDLOOP]);
    }
    Ok(())
}

fn eval_const_scalar(op: &Operand, const_regs: &HashMap<(u32, u8), u32>) -> Option<u32> {
    if op.src_modifier() != 0 {
        return None;
    }
    match op.reg_type {
        RT_IMMCONST => op.imm_u32.first().copied(),
        RT_TEMP => {
            let RegIndex::Imm(reg) = op.indices.first()? else {
                return None;
            };
            let comp = op.swizzle_4()[0];
            const_regs.get(&(*reg, comp)).copied()
        }
        _ => None,
    }
}

fn eval_const_vec4(op: &Operand, const_regs: &HashMap<(u32, u8), u32>) -> [Option<u32>; 4] {
    if op.src_modifier() != 0 {
        return [None; 4];
    }
    match op.reg_type {
        RT_IMMCONST => {
            if op.imm_u32.len() == 1 {
                [Some(op.imm_u32[0]); 4]
            } else if op.imm_u32.len() >= 4 {
                [
                    Some(op.imm_u32[0]),
                    Some(op.imm_u32[1]),
                    Some(op.imm_u32[2]),
                    Some(op.imm_u32[3]),
                ]
            } else {
                [None; 4]
            }
        }
        RT_TEMP => {
            let Some(RegIndex::Imm(reg)) = op.indices.first() else {
                return [None; 4];
            };
            let sw = op.swizzle_4();
            [
                const_regs.get(&(*reg, sw[0])).copied(),
                const_regs.get(&(*reg, sw[1])).copied(),
                const_regs.get(&(*reg, sw[2])).copied(),
                const_regs.get(&(*reg, sw[3])).copied(),
            ]
        }
        _ => [None; 4],
    }
}

fn update_const_regs(
    op: u32,
    ops: &[Operand],
    dst_n: usize,
    const_regs: &mut HashMap<(u32, u8), u32>,
) {
    let dst_count = dst_n.min(ops.len());
    if dst_count == 0 {
        return;
    }
    if dst_count == 1
        && matches!(
            op,
            OP_MOV | OP_IADD | OP_IMAD | OP_ISHL | OP_USHR | OP_AND | OP_OR
        )
    {
        let dst = &ops[0];
        if dst.reg_type != RT_TEMP {
            return;
        }
        let Some(RegIndex::Imm(reg)) = dst.indices.first() else {
            const_regs.clear();
            return;
        };
        let mask = dst.write_mask();
        let computed: [Option<u32>; 4] = match op {
            OP_MOV if ops.len() >= 2 => eval_const_vec4(&ops[1], const_regs),
            OP_IADD if ops.len() >= 3 => {
                let a = eval_const_vec4(&ops[1], const_regs);
                let b = eval_const_vec4(&ops[2], const_regs);
                std::array::from_fn(|c| a[c].zip(b[c]).map(|(x, y)| x.wrapping_add(y)))
            }
            OP_IMAD if ops.len() >= 4 => {
                let a = eval_const_vec4(&ops[1], const_regs);
                let b = eval_const_vec4(&ops[2], const_regs);
                let d = eval_const_vec4(&ops[3], const_regs);
                std::array::from_fn(|c| {
                    a[c].zip(b[c]).zip(d[c]).map(|((x, y), z)| x.wrapping_mul(y).wrapping_add(z))
                })
            }
            OP_ISHL if ops.len() >= 3 => {
                let a = eval_const_vec4(&ops[1], const_regs);
                let b = eval_const_vec4(&ops[2], const_regs);
                std::array::from_fn(|c| a[c].zip(b[c]).map(|(x, y)| x.wrapping_shl(y & 31)))
            }
            OP_USHR if ops.len() >= 3 => {
                let a = eval_const_vec4(&ops[1], const_regs);
                let b = eval_const_vec4(&ops[2], const_regs);
                std::array::from_fn(|c| a[c].zip(b[c]).map(|(x, y)| x.wrapping_shr(y & 31)))
            }
            OP_AND if ops.len() >= 3 => {
                let a = eval_const_vec4(&ops[1], const_regs);
                let b = eval_const_vec4(&ops[2], const_regs);
                std::array::from_fn(|c| a[c].zip(b[c]).map(|(x, y)| x & y))
            }
            OP_OR if ops.len() >= 3 => {
                let a = eval_const_vec4(&ops[1], const_regs);
                let b = eval_const_vec4(&ops[2], const_regs);
                std::array::from_fn(|c| a[c].zip(b[c]).map(|(x, y)| x | y))
            }
            _ => [None; 4],
        };
        for c in 0..4u8 {
            if (mask & (1 << c)) != 0 {
                if let Some(v) = computed[c as usize] {
                    const_regs.insert((*reg, c), v);
                } else {
                    const_regs.remove(&(*reg, c));
                }
            }
        }
        return;
    }

    // Invalidate all RT_TEMP destination operands for non-constant-folded ops, including
    // 2-dest ops whose first dst is RT_NULL (e.g. `imul null, r#, a, b`, `umul null, r#, a, b`,
    // `udiv null, r#, a, b`, `sincos null, r#, x`, `swapc`).
    for dst in &ops[..dst_count] {
        if dst.reg_type == RT_TEMP {
            if let Some(RegIndex::Imm(reg)) = dst.indices.first() {
                let mask = dst.write_mask();
                for c in 0..4u8 {
                    if (mask & (1 << c)) != 0 {
                        const_regs.remove(&(*reg, c));
                    }
                }
            } else {
                const_regs.clear();
                return;
            }
        }
    }
}

fn rewrite_indices_const(opnd: &mut Operand, const_regs: &HashMap<(u32, u8), u32>) {
    for idx in &mut opnd.indices {
        if let RegIndex::Rel { offset, addr } = idx {
            if let Some(v) = eval_const_scalar(addr, const_regs) {
                *idx = RegIndex::Imm(v.wrapping_add(offset.unwrap_or(0)));
            }
        }
    }
}

fn rewrite_operand_this(
    opnd: &mut Operand,
    this_vals: [u32; 4],
    const_regs: &HashMap<(u32, u8), u32>,
    needed_cbs: &mut BTreeMap<u32, CbDeclInfo>,
) -> Result<(), String> {
    if opnd.reg_type == RT_THIS {
        let sw = opnd.swizzle_4();
        let vals = [
            this_vals[sw[0] as usize],
            this_vals[sw[1] as usize],
            this_vals[sw[2] as usize],
            this_vals[sw[3] as usize],
        ];
        if opnd.dim() == 1 || opnd.swizzle_mode() == 2 {
            *opnd = Operand::imm_scalar(vals[0]);
        } else {
            *opnd = Operand::imm_vec4(vals);
        }
        return Ok(());
    }

    // Rewrite any `this[0]` nested inside index expressions first, then fold constant indices.
    for idx in &mut opnd.indices {
        if let RegIndex::Rel { offset, addr } = idx {
            rewrite_operand_this(addr, this_vals, const_regs, needed_cbs)?;
            if let Some(v) = eval_const_scalar(addr, const_regs) {
                *idx = RegIndex::Imm(v.wrapping_add(offset.unwrap_or(0)));
            }
        }
    }

    // Reject unresolved dynamic indexing into SM5.0 static resource (`t[]`) / sampler (`s[]`) tables.
    if (opnd.reg_type == RT_RESOURCE || opnd.reg_type == RT_SAMPLER)
        && opnd.indices.iter().any(|idx| matches!(idx, RegIndex::Rel { .. }))
    {
        let kind = if opnd.reg_type == RT_RESOURCE { "t[]" } else { "s[]" };
        return Err(format!(
            "SM5 specialization could not resolve dynamic {kind} index to a static register"
        ));
    }

    // Track required static CB declarations for any constant buffer access after folding.
    if opnd.reg_type == RT_CONSTBUFFER && opnd.indices.len() >= 2 {
        let slot = match opnd.indices[0] {
            RegIndex::Imm(s) => s,
            RegIndex::Rel { .. } => {
                return Err("SM5 specialization could not resolve dynamic cb[slot] index to a static CB slot".into());
            }
        };
        let entry = needed_cbs
            .entry(slot)
            .or_insert(CbDeclInfo { size: 1, dynamic_indexed: false });
        match opnd.indices[1] {
            RegIndex::Imm(vec_off) => {
                entry.size = entry.size.max(vec_off.saturating_add(1));
            }
            RegIndex::Rel { offset, .. } => {
                entry.dynamic_indexed = true;
                entry.size = entry.size.max(offset.unwrap_or(0).saturating_add(1)).max(4096);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 6. SM4/SM5 Bytecode Virtual Machine (Genuine VS / GS Execution for Stream Output)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum VmSrv {
    /// Raw byte-address buffer (`ld_raw`) or structured buffer (`ld_structured`) or typed buffer (`ld`).
    Buffer {
        bytes: Vec<u8>,
        first_element: u32,
        num_elements: u32,
        stride: u32,
        format: u32,
    },
    /// CPU-staged 2D texture (`ld` / `sample_l`).
    Texture2D {
        bytes: Vec<u8>,
        width: u32,
        height: u32,
        row_pitch: u32,
        format: u32,
    },
}

pub struct VmResources<'a> {
    pub cbs: &'a [Option<(Vec<u8>, u32)>], // (bytes, first_constant_vec4)
    pub srvs: &'a [Option<VmSrv>],
}

#[derive(Clone, Debug)]
pub struct ParsedShader {
    pub stage: u32, // 0=PS, 1=VS, 2=GS, 3=HS, 4=DS, 5=CS
    pub temp_count: usize,
    pub indexable_temps: HashMap<u32, usize>,
    pub icb: Vec<[u32; 4]>,
    pub gs_meta: GsMetadata,
    pub isgn: Vec<SigElement>,
    pub osgn: Vec<SigElement>,
    insns: Vec<DecodedInsn>,
    labels: HashMap<u32, usize>,
    /// Pre-resolved structured control-flow jump table:
    /// - `if`: `(else_or_endif_idx, endif_idx)`
    /// - `else`: `endif_idx`
    /// - `loop`: `endloop_idx`
    /// - `endloop`: `loop_idx`
    /// - `switch`: `(Vec<(u32, usize)>, Option<usize>, endswitch_idx)`
    if_jumps: HashMap<usize, (usize, usize)>,
    else_jumps: HashMap<usize, usize>,
    loop_end: HashMap<usize, usize>,
    end_to_loop: HashMap<usize, usize>,
    switch_map: HashMap<usize, (Vec<(u32, usize)>, Option<usize>, usize)>,
}

impl ParsedShader {
    pub fn parse(dxbc: &[u8]) -> Result<Self, String> {
        let (_, _, words) = extract_shex(dxbc)?;
        let stage = (words[0] >> 16) & 0xffff;
        let isgn = parse_input_signature(dxbc)?;
        let osgn = parse_output_signature(dxbc)?;
        let gs_meta = parse_gs_metadata(dxbc);
        let decoded = decode_shex_instructions(&words)?;

        let mut temp_count = 0usize;
        let mut indexable_temps = HashMap::new();
        let mut icb = Vec::new();
        let mut exec_insns = Vec::new();

        for insn in decoded {
            match insn.op {
                OP_DCL_TEMPS if insn.raw_words.len() >= 2 => {
                    let tc = insn.raw_words[1] as usize;
                    if tc > 4096 {
                        return Err(format!("SM5 dcl_temps {tc} exceeds SM5 limit (4096)"));
                    }
                    temp_count = temp_count.max(tc);
                }
                OP_DCL_INDEXABLE_TEMP if insn.raw_words.len() >= 3 => {
                    let len = insn.raw_words[2] as usize;
                    if len > 65536 {
                        return Err(format!("SM5 dcl_indexableTemp length {len} exceeds limit"));
                    }
                    indexable_temps.insert(insn.raw_words[1], len);
                }
                OP_CUSTOMDATA => {
                    // CustomData class 0 = immediate constant buffer (`dcl_immediateConstantBuffer`)
                    let class = (insn.opcode_token >> 11) & 0x1f_ffff;
                    if class == 0 && insn.raw_words.len() >= 2 {
                        let data = &insn.raw_words[2..];
                        for chunk in data.chunks_exact(4) {
                            icb.push([chunk[0], chunk[1], chunk[2], chunk[3]]);
                        }
                    }
                }
                op if is_declaration_opcode(op) => {}
                _ => {
                    exec_insns.push(insn);
                }
            }
        }

        // Pre-resolve labels and structured control flow.
        let mut labels = HashMap::new();
        let mut if_jumps = HashMap::new();
        let mut else_jumps = HashMap::new();
        let mut loop_end = HashMap::new();
        let mut end_to_loop = HashMap::new();
        let mut switch_map: HashMap<usize, (Vec<(u32, usize)>, Option<usize>, usize)> = HashMap::new();

        let mut if_stack: Vec<(usize, Option<usize>)> = Vec::new();
        let mut loop_stack: Vec<usize> = Vec::new();
        let mut switch_stack: Vec<(usize, Vec<(u32, usize)>, Option<usize>)> = Vec::new();

        for (i, ins) in exec_insns.iter().enumerate() {
            match ins.op {
                OP_LABEL => {
                    if let Ok(id) = extract_label_id(ins) {
                        labels.insert(id, i);
                    }
                }
                OP_IF => if_stack.push((i, None)),
                OP_ELSE => {
                    if let Some(top) = if_stack.last_mut() {
                        top.1 = Some(i);
                    }
                }
                OP_ENDIF => {
                    if let Some((if_idx, else_idx)) = if_stack.pop() {
                        let target_false = else_idx.map_or(i, |e| e + 1);
                        if_jumps.insert(if_idx, (target_false, i));
                        if let Some(e) = else_idx {
                            else_jumps.insert(e, i);
                        }
                    }
                }
                OP_LOOP => loop_stack.push(i),
                OP_ENDLOOP => {
                    if let Some(l) = loop_stack.pop() {
                        loop_end.insert(l, i);
                        end_to_loop.insert(i, l);
                    }
                }
                OP_SWITCH => switch_stack.push((i, Vec::new(), None)),
                OP_CASE => {
                    if let Some(top) = switch_stack.last_mut() {
                        let val = ins
                            .operands
                            .first()
                            .and_then(|o| o.imm_u32.first().copied())
                            .unwrap_or(0);
                        top.1.push((val, i + 1));
                    }
                }
                OP_DEFAULT => {
                    if let Some(top) = switch_stack.last_mut() {
                        top.2 = Some(i + 1);
                    }
                }
                OP_ENDSWITCH => {
                    if let Some((sw_idx, cases, def)) = switch_stack.pop() {
                        switch_map.insert(sw_idx, (cases, def, i));
                    }
                }
                _ => {}
            }
        }

        Ok(Self {
            stage,
            temp_count,
            indexable_temps,
            icb,
            gs_meta,
            isgn,
            osgn,
            insns: exec_insns,
            labels,
            if_jumps,
            else_jumps,
            loop_end,
            end_to_loop,
            switch_map,
        })
    }
}

/// Output emitted by one Geometry Shader invocation across all 4 SO streams.
#[derive(Clone, Debug, Default)]
pub struct GsInvocationOutput {
    /// Per stream `0..4`: `Some(regs)` for emitted vertex, `None` for strip cut (`cut`/`cut_stream`).
    pub streams: [Vec<Option<Vec<[u32; 4]>>>; 4],
}

pub struct VmState {
    pub temps: Vec<[u32; 4]>,
    pub x_temps: HashMap<u32, Vec<[u32; 4]>>,
    pub inputs_1d: Vec<[u32; 4]>,
    pub inputs_2d: Vec<Vec<[u32; 4]>>,
    pub outputs: Vec<[u32; 4]>,
    pub prim_id: u32,
    pub gs_instance_id: u32,
    pub emitted_total: u32,
    pub gs_out: GsInvocationOutput,
}

impl VmState {
    pub fn new(shader: &ParsedShader) -> Self {
        // Real FXC shaders encode dedicated system-value signature entries (e.g. GS ISGN
        // SV_PrimitiveID/SV_GSInstanceID, PS OSGN SV_Depth/SV_Coverage) with register = u32::MAX.
        // Filter those out so they never try to allocate 4 GiB+ register files.
        let max_out_reg = shader
            .osgn
            .iter()
            .filter(|e| e.register != u32::MAX && e.register < 64)
            .map(|e| e.register as usize + 1)
            .max()
            .unwrap_or(0)
            .max(8);
        let max_in_reg = shader
            .isgn
            .iter()
            .filter(|e| e.register != u32::MAX && e.register < 64)
            .map(|e| e.register as usize + 1)
            .max()
            .unwrap_or(0)
            .max(8);
        let mut x_temps = HashMap::new();
        for (&id, &len) in &shader.indexable_temps {
            x_temps.insert(id, vec![[0u32; 4]; len]);
        }
        Self {
            temps: vec![[0u32; 4]; shader.temp_count.max(1)],
            x_temps,
            inputs_1d: vec![[0u32; 4]; max_in_reg],
            inputs_2d: Vec::new(),
            outputs: vec![[0u32; 4]; max_out_reg],
            prim_id: 0,
            gs_instance_id: 0,
            emitted_total: 0,
            gs_out: GsInvocationOutput::default(),
        }
    }

    pub fn execute(&mut self, shader: &ParsedShader, res: &VmResources<'_>) -> Result<(), String> {
        let mut pc = 0usize;
        // Save `(ret_pc, blocks_len)` so an early `ret`/`retc` inside a subroutine loop/switch
        // cleanly unwinds any open subroutine block frames before resuming the caller.
        let mut call_stack: Vec<(usize, usize)> = Vec::new();
        // Structured block stack to resolve `break` / `continue` cleanly for loops & switches.
        enum BlockKind {
            Loop { start: usize, end: usize },
            Switch { end: usize },
        }
        let mut blocks: Vec<BlockKind> = Vec::new();
        let mut steps = 0usize;
        const MAX_STEPS: usize = 1_000_000;

        while pc < shader.insns.len() {
            steps += 1;
            if steps > MAX_STEPS {
                return Err("SM5 VM exceeded step limit (possible infinite loop in shader)".into());
            }
            let ins = &shader.insns[pc];
            let sat = (ins.opcode_token & SATURATE_BIT) != 0;
            let cond_nz = (ins.opcode_token & COND_NZ_BIT) != 0;

            match ins.op {
                OP_NOP => {
                    pc += 1;
                }
                OP_RET => {
                    if let Some((ret_pc, saved_blocks)) = call_stack.pop() {
                        blocks.truncate(saved_blocks);
                        pc = ret_pc;
                    } else {
                        break;
                    }
                }
                OP_RETC => {
                    let c = self.read_src_u32(shader, res, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        if let Some((ret_pc, saved_blocks)) = call_stack.pop() {
                            blocks.truncate(saved_blocks);
                            pc = ret_pc;
                        } else {
                            break;
                        }
                    } else {
                        pc += 1;
                    }
                }
                OP_CALL => {
                    let lbl = self.resolve_idx(shader, res, &ins.operands[0].indices[0])?;
                    let target = *shader
                        .labels
                        .get(&lbl)
                        .ok_or_else(|| format!("SM5 call to unknown label {lbl}"))?;
                    call_stack.push((pc + 1, blocks.len()));
                    pc = target + 1;
                }
                OP_CALLC => {
                    let c = self.read_src_u32(shader, res, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        let lbl = self.resolve_idx(shader, res, &ins.operands[1].indices[0])?;
                        let target = *shader
                            .labels
                            .get(&lbl)
                            .ok_or_else(|| format!("SM5 callc to unknown label {lbl}"))?;
                        call_stack.push((pc + 1, blocks.len()));
                        pc = target + 1;
                    } else {
                        pc += 1;
                    }
                }
                OP_LABEL => {
                    // Hit function body section after main; stop main execution.
                    break;
                }
                OP_IF => {
                    let c = self.read_src_u32(shader, res, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        pc += 1;
                    } else {
                        let &(false_pc, _) = shader
                            .if_jumps
                            .get(&pc)
                            .ok_or("unmatched SM5 if instruction")?;
                        pc = false_pc;
                    }
                }
                OP_ELSE => {
                    let &endif_pc = shader
                        .else_jumps
                        .get(&pc)
                        .ok_or("unmatched SM5 else instruction")?;
                    pc = endif_pc + 1;
                }
                OP_ENDIF => {
                    pc += 1;
                }
                OP_LOOP => {
                    let &end = shader
                        .loop_end
                        .get(&pc)
                        .ok_or("unmatched SM5 loop instruction")?;
                    blocks.push(BlockKind::Loop { start: pc + 1, end });
                    pc += 1;
                }
                OP_ENDLOOP => {
                    let &start = shader
                        .end_to_loop
                        .get(&pc)
                        .ok_or("unmatched SM5 endloop instruction")?;
                    pc = start + 1;
                }
                OP_BREAK => {
                    match blocks.pop() {
                        Some(BlockKind::Loop { end, .. }) | Some(BlockKind::Switch { end }) => {
                            pc = end + 1;
                        }
                        None => return Err("SM5 break outside loop/switch".into()),
                    }
                }
                OP_BREAKC => {
                    let c = self.read_src_u32(shader, res, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        match blocks.pop() {
                            Some(BlockKind::Loop { end, .. }) | Some(BlockKind::Switch { end }) => {
                                pc = end + 1;
                            }
                            None => return Err("SM5 breakc outside loop/switch".into()),
                        }
                    } else {
                        pc += 1;
                    }
                }
                OP_CONTINUE => {
                    // Pop any enclosing switch inside the loop.
                    while matches!(blocks.last(), Some(BlockKind::Switch { .. })) {
                        blocks.pop();
                    }
                    match blocks.last() {
                        Some(BlockKind::Loop { start, .. }) => pc = *start,
                        _ => return Err("SM5 continue outside loop".into()),
                    }
                }
                OP_CONTINUEC => {
                    let c = self.read_src_u32(shader, res, &ins.operands[0])[0];
                    if (c != 0) == cond_nz {
                        while matches!(blocks.last(), Some(BlockKind::Switch { .. })) {
                            blocks.pop();
                        }
                        match blocks.last() {
                            Some(BlockKind::Loop { start, .. }) => pc = *start,
                            _ => return Err("SM5 continuec outside loop".into()),
                        }
                    } else {
                        pc += 1;
                    }
                }
                OP_SWITCH => {
                    let val = self.read_src_u32(shader, res, &ins.operands[0])[0];
                    let (cases, def, end) = shader
                        .switch_map
                        .get(&pc)
                        .ok_or("unmatched SM5 switch instruction")?;
                    blocks.push(BlockKind::Switch { end: *end });
                    if let Some(&(_, target)) = cases.iter().find(|&&(v, _)| v == val) {
                        pc = target;
                    } else if let Some(d) = def {
                        pc = *d;
                    } else {
                        blocks.pop();
                        pc = end + 1;
                    }
                }
                OP_CASE | OP_DEFAULT => {
                    pc += 1;
                }
                OP_ENDSWITCH => {
                    if matches!(blocks.last(), Some(BlockKind::Switch { .. })) {
                        blocks.pop();
                    }
                    pc += 1;
                }
                OP_EMIT => {
                    self.emit_vertex(shader, 0);
                    pc += 1;
                }
                OP_CUT => {
                    self.gs_out.streams[0].push(None);
                    pc += 1;
                }
                OP_EMITTHENCUT => {
                    self.emit_vertex(shader, 0);
                    self.gs_out.streams[0].push(None);
                    pc += 1;
                }
                OP_EMIT_STREAM => {
                    let s = self.read_stream_idx(&ins.operands[0]);
                    self.emit_vertex(shader, s);
                    pc += 1;
                }
                OP_CUT_STREAM => {
                    let s = self.read_stream_idx(&ins.operands[0]);
                    if s < 4 {
                        self.gs_out.streams[s].push(None);
                    }
                    pc += 1;
                }
                OP_EMITTHENCUT_STREAM => {
                    let s = self.read_stream_idx(&ins.operands[0]);
                    self.emit_vertex(shader, s);
                    if s < 4 {
                        self.gs_out.streams[s].push(None);
                    }
                    pc += 1;
                }
                OP_MOV => {
                    let v = self.read_src_raw_with_fmod(shader, res, &ins.operands[1]);
                    self.write_dst_f_or_u(shader, res, &ins.operands[0], v, sat)?;
                    pc += 1;
                }
                OP_MOVC => {
                    let c = self.read_src_u32(shader, res, &ins.operands[1]);
                    let a = self.read_src_raw_with_fmod(shader, res, &ins.operands[2]);
                    let b = self.read_src_raw_with_fmod(shader, res, &ins.operands[3]);
                    let out = std::array::from_fn(|i| if c[i] != 0 { a[i] } else { b[i] });
                    self.write_dst_f_or_u(shader, res, &ins.operands[0], out, sat)?;
                    pc += 1;
                }
                OP_SWAPC => {
                    let c = self.read_src_u32(shader, res, &ins.operands[2]);
                    let a = self.read_src_raw_with_fmod(shader, res, &ins.operands[3]);
                    let b = self.read_src_raw_with_fmod(shader, res, &ins.operands[4]);
                    let d0 = std::array::from_fn(|i| if c[i] != 0 { b[i] } else { a[i] });
                    let d1 = std::array::from_fn(|i| if c[i] != 0 { a[i] } else { b[i] });
                    self.write_dst_u32(shader, res, &ins.operands[0], d0)?;
                    self.write_dst_u32(shader, res, &ins.operands[1], d1)?;
                    pc += 1;
                }
                // --- Float ALU ---
                OP_ADD => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] + b[i]), sat)?;
                    pc += 1;
                }
                OP_MUL => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] * b[i]), sat)?;
                    pc += 1;
                }
                OP_MAD => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    let c = self.read_src_f32(shader, res, &ins.operands[3]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] * b[i] + c[i]), sat)?;
                    pc += 1;
                }
                OP_DIV => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] / b[i]), sat)?;
                    pc += 1;
                }
                OP_DP2 => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    let d = a[0] * b[0] + a[1] * b[1];
                    self.write_dst_f32(shader, res, &ins.operands[0], [d; 4], sat)?;
                    pc += 1;
                }
                OP_DP3 => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
                    self.write_dst_f32(shader, res, &ins.operands[0], [d; 4], sat)?;
                    pc += 1;
                }
                OP_DP4 => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
                    self.write_dst_f32(shader, res, &ins.operands[0], [d; 4], sat)?;
                    pc += 1;
                }
                OP_MIN => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].min(b[i])), sat)?;
                    pc += 1;
                }
                OP_MAX => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].max(b[i])), sat)?;
                    pc += 1;
                }
                OP_FRC => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] - a[i].floor()), sat)?;
                    pc += 1;
                }
                OP_SQRT => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].sqrt()), sat)?;
                    pc += 1;
                }
                OP_RSQ => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| 1.0 / a[i].sqrt()), sat)?;
                    pc += 1;
                }
                OP_RCP => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| 1.0 / a[i]), sat)?;
                    pc += 1;
                }
                OP_EXP => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].exp2()), sat)?;
                    pc += 1;
                }
                OP_LOG => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].log2()), sat)?;
                    pc += 1;
                }
                OP_SINCOS => {
                    let a = self.read_src_f32(shader, res, &ins.operands[2]);
                    let s = std::array::from_fn(|i| a[i].sin());
                    let c = std::array::from_fn(|i| a[i].cos());
                    if ins.operands[0].reg_type != RT_NULL {
                        self.write_dst_f32(shader, res, &ins.operands[0], s, sat)?;
                    }
                    if ins.operands[1].reg_type != RT_NULL {
                        self.write_dst_f32(shader, res, &ins.operands[1], c, sat)?;
                    }
                    pc += 1;
                }
                OP_ROUND_NE => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].round_ties_even()), sat)?;
                    pc += 1;
                }
                OP_ROUND_NI => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].floor()), sat)?;
                    pc += 1;
                }
                OP_ROUND_PI => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].ceil()), sat)?;
                    pc += 1;
                }
                OP_ROUND_Z => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].trunc()), sat)?;
                    pc += 1;
                }
                OP_EQ => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] == b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                OP_NE => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] != b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                OP_LT => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] < b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                OP_GE => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    let b = self.read_src_f32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] >= b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                // --- Conversions ---
                OP_FTOI => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| (a[i] as i32) as u32))?;
                    pc += 1;
                }
                OP_FTOU => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] as u32))?;
                    pc += 1;
                }
                OP_ITOF => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] as f32), sat)?;
                    pc += 1;
                }
                OP_UTOF => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] as f32), sat)?;
                    pc += 1;
                }
                OP_F32TOF16 => {
                    let a = self.read_src_f32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| f32_to_f16(a[i]) as u32))?;
                    pc += 1;
                }
                OP_F16TOF32 => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| f16_to_f32(a[i] as u16)), sat)?;
                    pc += 1;
                }
                // --- Integer / Uint / Bitwise ALU ---
                OP_IADD => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    let b = self.read_src_i32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].wrapping_add(b[i]) as u32))?;
                    pc += 1;
                }
                OP_IMAD => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    let b = self.read_src_i32(shader, res, &ins.operands[2]);
                    let c = self.read_src_i32(shader, res, &ins.operands[3]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].wrapping_mul(b[i]).wrapping_add(c[i]) as u32))?;
                    pc += 1;
                }
                OP_IMUL => {
                    let a = self.read_src_i32(shader, res, &ins.operands[2]);
                    let b = self.read_src_i32(shader, res, &ins.operands[3]);
                    let mut hi = [0u32; 4];
                    let mut lo = [0u32; 4];
                    for i in 0..4 {
                        let prod = (a[i] as i64).wrapping_mul(b[i] as i64) as u64;
                        hi[i] = (prod >> 32) as u32;
                        lo[i] = prod as u32;
                    }
                    if ins.operands[0].reg_type != RT_NULL {
                        self.write_dst_u32(shader, res, &ins.operands[0], hi)?;
                    }
                    if ins.operands[1].reg_type != RT_NULL {
                        self.write_dst_u32(shader, res, &ins.operands[1], lo)?;
                    }
                    pc += 1;
                }
                OP_UMUL => {
                    let a = self.read_src_u32(shader, res, &ins.operands[2]);
                    let b = self.read_src_u32(shader, res, &ins.operands[3]);
                    let mut hi = [0u32; 4];
                    let mut lo = [0u32; 4];
                    for i in 0..4 {
                        let prod = (a[i] as u64).wrapping_mul(b[i] as u64);
                        hi[i] = (prod >> 32) as u32;
                        lo[i] = prod as u32;
                    }
                    if ins.operands[0].reg_type != RT_NULL {
                        self.write_dst_u32(shader, res, &ins.operands[0], hi)?;
                    }
                    if ins.operands[1].reg_type != RT_NULL {
                        self.write_dst_u32(shader, res, &ins.operands[1], lo)?;
                    }
                    pc += 1;
                }
                OP_UDIV => {
                    let a = self.read_src_u32(shader, res, &ins.operands[2]);
                    let b = self.read_src_u32(shader, res, &ins.operands[3]);
                    let mut q = [u32::MAX; 4];
                    let mut r = [u32::MAX; 4];
                    for i in 0..4 {
                        if b[i] != 0 {
                            q[i] = a[i] / b[i];
                            r[i] = a[i] % b[i];
                        }
                    }
                    if ins.operands[0].reg_type != RT_NULL {
                        self.write_dst_u32(shader, res, &ins.operands[0], q)?;
                    }
                    if ins.operands[1].reg_type != RT_NULL {
                        self.write_dst_u32(shader, res, &ins.operands[1], r)?;
                    }
                    pc += 1;
                }
                OP_INEG => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].wrapping_neg() as u32))?;
                    pc += 1;
                }
                OP_IMAX => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    let b = self.read_src_i32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].max(b[i]) as u32))?;
                    pc += 1;
                }
                OP_IMIN => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    let b = self.read_src_i32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].min(b[i]) as u32))?;
                    pc += 1;
                }
                OP_UMAX => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].max(b[i])))?;
                    pc += 1;
                }
                OP_UMIN => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].min(b[i])))?;
                    pc += 1;
                }
                OP_IEQ => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    let b = self.read_src_i32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] == b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                OP_INE => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    let b = self.read_src_i32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] != b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                OP_ILT => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    let b = self.read_src_i32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] < b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                OP_IGE => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    let b = self.read_src_i32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] >= b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                OP_ULT => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] < b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                OP_UGE => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] >= b[i] { u32::MAX } else { 0 }))?;
                    pc += 1;
                }
                OP_ISHL => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].wrapping_shl(b[i] & 31)))?;
                    pc += 1;
                }
                OP_ISHR => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].wrapping_shr(b[i] & 31) as u32))?;
                    pc += 1;
                }
                OP_USHR => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].wrapping_shr(b[i] & 31)))?;
                    pc += 1;
                }
                OP_AND => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] & b[i]))?;
                    pc += 1;
                }
                OP_OR => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] | b[i]))?;
                    pc += 1;
                }
                OP_XOR => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    let b = self.read_src_u32(shader, res, &ins.operands[2]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i] ^ b[i]))?;
                    pc += 1;
                }
                OP_NOT => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| !a[i]))?;
                    pc += 1;
                }
                OP_COUNTBITS => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].count_ones()))?;
                    pc += 1;
                }
                OP_FIRSTBIT_HI => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] == 0 { u32::MAX } else { a[i].leading_zeros() }))?;
                    pc += 1;
                }
                OP_FIRSTBIT_LO => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| if a[i] == 0 { u32::MAX } else { a[i].trailing_zeros() }))?;
                    pc += 1;
                }
                OP_FIRSTBIT_SHI => {
                    let a = self.read_src_i32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| {
                        let u = if a[i] < 0 { !(a[i] as u32) } else { a[i] as u32 };
                        if u == 0 { u32::MAX } else { u.leading_zeros() }
                    }))?;
                    pc += 1;
                }
                OP_BFREV => {
                    let a = self.read_src_u32(shader, res, &ins.operands[1]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| a[i].reverse_bits()))?;
                    pc += 1;
                }
                OP_UBFE => {
                    let w = self.read_src_u32(shader, res, &ins.operands[1]);
                    let o = self.read_src_u32(shader, res, &ins.operands[2]);
                    let v = self.read_src_u32(shader, res, &ins.operands[3]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| {
                        let width = w[i] & 0x1f;
                        let off = o[i] & 0x1f;
                        if width == 0 { 0 } else if width + off < 32 { (v[i] << (32 - width - off)) >> (32 - width) } else { v[i] >> off }
                    }))?;
                    pc += 1;
                }
                OP_IBFE => {
                    let w = self.read_src_u32(shader, res, &ins.operands[1]);
                    let o = self.read_src_u32(shader, res, &ins.operands[2]);
                    let v = self.read_src_i32(shader, res, &ins.operands[3]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| {
                        let width = w[i] & 0x1f;
                        let off = o[i] & 0x1f;
                        if width == 0 { 0 } else if width + off < 32 { ((v[i] << (32 - width - off)) >> (32 - width)) as u32 } else { (v[i] >> off) as u32 }
                    }))?;
                    pc += 1;
                }
                OP_BFI => {
                    let w = self.read_src_u32(shader, res, &ins.operands[1]);
                    let o = self.read_src_u32(shader, res, &ins.operands[2]);
                    let ins_v = self.read_src_u32(shader, res, &ins.operands[3]);
                    let base = self.read_src_u32(shader, res, &ins.operands[4]);
                    self.write_dst_u32(shader, res, &ins.operands[0], std::array::from_fn(|i| {
                        let width = w[i] & 0x1f;
                        let off = o[i] & 0x1f;
                        let bitmask = (((1u64 << width) - 1) as u32).wrapping_shl(off);
                        ((ins_v[i].wrapping_shl(off)) & bitmask) | (base[i] & !bitmask)
                    }))?;
                    pc += 1;
                }
                // --- Resource Loads (SRVs: raw, structured, typed buffer, 2D texture) ---
                OP_LD_RAW => {
                    let byte_off = self.read_src_u32(shader, res, &ins.operands[1])[0] as usize;
                    let slot = self.resolve_idx(shader, res, &ins.operands[2].indices[0])? as usize;
                    let sw = ins.operands[2].swizzle_4();
                    let raw = self.load_srv_raw(res, slot, byte_off);
                    let swizzled = [raw[sw[0] as usize], raw[sw[1] as usize], raw[sw[2] as usize], raw[sw[3] as usize]];
                    self.write_dst_u32(shader, res, &ins.operands[0], swizzled)?;
                    pc += 1;
                }
                OP_LD_STRUCTURED => {
                    let elem_idx = self.read_src_u32(shader, res, &ins.operands[1])[0] as usize;
                    let elem_off = self.read_src_u32(shader, res, &ins.operands[2])[0] as usize;
                    let slot = self.resolve_idx(shader, res, &ins.operands[3].indices[0])? as usize;
                    let sw = ins.operands[3].swizzle_4();
                    let raw = self.load_srv_structured(res, slot, elem_idx, elem_off);
                    let swizzled = [raw[sw[0] as usize], raw[sw[1] as usize], raw[sw[2] as usize], raw[sw[3] as usize]];
                    self.write_dst_u32(shader, res, &ins.operands[0], swizzled)?;
                    pc += 1;
                }
                OP_LD => {
                    let coord = self.read_src_u32(shader, res, &ins.operands[1]);
                    let slot = self.resolve_idx(shader, res, &ins.operands[2].indices[0])? as usize;
                    let sw = ins.operands[2].swizzle_4();
                    let raw = self.load_srv_typed(res, slot, coord);
                    let swizzled = [raw[sw[0] as usize], raw[sw[1] as usize], raw[sw[2] as usize], raw[sw[3] as usize]];
                    self.write_dst_u32(shader, res, &ins.operands[0], swizzled)?;
                    pc += 1;
                }
                OP_BUFINFO => {
                    let slot = self.resolve_idx(shader, res, &ins.operands[1].indices[0])? as usize;
                    let cnt = match res.srvs.get(slot).and_then(|s| s.as_ref()) {
                        Some(VmSrv::Buffer { num_elements, .. }) => *num_elements,
                        _ => 0,
                    };
                    self.write_dst_u32(shader, res, &ins.operands[0], [cnt, 0, 0, 0])?;
                    pc += 1;
                }
                OP_RESINFO => {
                    let slot = self.resolve_idx(shader, res, &ins.operands[2].indices[0])? as usize;
                    let info = match res.srvs.get(slot).and_then(|s| s.as_ref()) {
                        Some(VmSrv::Texture2D { width, height, .. }) => [*width, *height, 0, 1],
                        Some(VmSrv::Buffer { num_elements, .. }) => [*num_elements, 0, 0, 1],
                        None => [0; 4],
                    };
                    let ret_uint = ((ins.opcode_token >> 11) & 0x3) == 2;
                    if ret_uint {
                        self.write_dst_u32(shader, res, &ins.operands[0], info)?;
                    } else {
                        self.write_dst_f32(shader, res, &ins.operands[0], std::array::from_fn(|i| info[i] as f32), false)?;
                    }
                    pc += 1;
                }
                OP_SAMPLE_LOD => {
                    let uv = self.read_src_f32(shader, res, &ins.operands[1]);
                    let slot = self.resolve_idx(shader, res, &ins.operands[2].indices[0])? as usize;
                    let sw = ins.operands[2].swizzle_4();
                    let raw = self.sample_srv_2d_nearest(res, slot, uv[0], uv[1]);
                    let swizzled = [raw[sw[0] as usize], raw[sw[1] as usize], raw[sw[2] as usize], raw[sw[3] as usize]];
                    self.write_dst_u32(shader, res, &ins.operands[0], swizzled)?;
                    pc += 1;
                }
                other => {
                    return Err(format!("SM5 VM: unsupported opcode {other:#x} at insn {pc}"));
                }
            }
        }
        Ok(())
    }

    fn emit_vertex(&mut self, shader: &ParsedShader, stream: usize) {
        if stream >= 4 {
            return;
        }
        let limit = shader.gs_meta.max_output_vertices;
        if limit > 0 && self.emitted_total >= limit {
            return;
        }
        self.emitted_total += 1;
        self.gs_out.streams[stream].push(Some(self.outputs.clone()));
    }

    fn read_stream_idx(&self, opnd: &Operand) -> usize {
        if opnd.reg_type == RT_STREAM {
            if let Some(RegIndex::Imm(s)) = opnd.indices.first() {
                return *s as usize;
            }
        }
        0
    }

    fn resolve_idx(&self, shader: &ParsedShader, res: &VmResources<'_>, idx: &RegIndex) -> Result<u32, String> {
        match idx {
            RegIndex::Imm(v) => Ok(*v),
            RegIndex::Rel { offset, addr } => {
                let v = self.read_src_u32(shader, res, addr)[0];
                Ok(v.wrapping_add(offset.unwrap_or(0)))
            }
        }
    }

    fn read_operand_base(&self, shader: &ParsedShader, res: &VmResources<'_>, opnd: &Operand) -> [u32; 4] {
        match opnd.reg_type {
            RT_IMMCONST => {
                if opnd.imm_u32.len() == 1 {
                    [opnd.imm_u32[0]; 4]
                } else if opnd.imm_u32.len() >= 4 {
                    [opnd.imm_u32[0], opnd.imm_u32[1], opnd.imm_u32[2], opnd.imm_u32[3]]
                } else {
                    [0; 4]
                }
            }
            RT_TEMP => {
                let r = opnd.indices.first().and_then(|i| self.resolve_idx(shader, res, i).ok()).unwrap_or(0) as usize;
                self.temps.get(r).copied().unwrap_or([0; 4])
            }
            RT_INDEXABLE_TEMP => {
                let id = opnd.indices.first().and_then(|i| self.resolve_idx(shader, res, i).ok()).unwrap_or(0);
                let elem = opnd.indices.get(1).and_then(|i| self.resolve_idx(shader, res, i).ok()).unwrap_or(0) as usize;
                self.x_temps.get(&id).and_then(|v| v.get(elem)).copied().unwrap_or([0; 4])
            }
            RT_INPUT => {
                if opnd.indices.len() >= 2 {
                    // 2D GS/HS input: v[vertex_idx][attr_reg]
                    let v_idx = self.resolve_idx(shader, res, &opnd.indices[0]).unwrap_or(0) as usize;
                    let a_reg = self.resolve_idx(shader, res, &opnd.indices[1]).unwrap_or(0) as usize;
                    self.inputs_2d.get(v_idx).and_then(|v| v.get(a_reg)).copied().unwrap_or([0; 4])
                } else {
                    let r = opnd.indices.first().and_then(|i| self.resolve_idx(shader, res, i).ok()).unwrap_or(0) as usize;
                    self.inputs_1d.get(r).copied().unwrap_or([0; 4])
                }
            }
            RT_OUTPUT => {
                let r = opnd.indices.first().and_then(|i| self.resolve_idx(shader, res, i).ok()).unwrap_or(0) as usize;
                self.outputs.get(r).copied().unwrap_or([0; 4])
            }
            RT_CONSTBUFFER => {
                let slot = opnd.indices.first().and_then(|i| self.resolve_idx(shader, res, i).ok()).unwrap_or(0) as usize;
                let vec_idx = opnd.indices.get(1).and_then(|i| self.resolve_idx(shader, res, i).ok()).unwrap_or(0);
                if let Some(Some((bytes, first_c))) = res.cbs.get(slot) {
                    let off = (first_c.saturating_add(vec_idx) as usize).saturating_mul(16);
                    [
                        rd_u32(bytes, off).unwrap_or(0),
                        rd_u32(bytes, off + 4).unwrap_or(0),
                        rd_u32(bytes, off + 8).unwrap_or(0),
                        rd_u32(bytes, off + 12).unwrap_or(0),
                    ]
                } else {
                    [0; 4]
                }
            }
            RT_IMMCONSTBUFFER => {
                let idx = opnd.indices.first().and_then(|i| self.resolve_idx(shader, res, i).ok()).unwrap_or(0) as usize;
                shader.icb.get(idx).copied().unwrap_or([0; 4])
            }
            RT_PRIMID => [self.prim_id, 0, 0, 0],
            RT_GS_INSTANCE_ID => [self.gs_instance_id, 0, 0, 0],
            _ => [0; 4],
        }
    }

    fn read_src_u32(&self, shader: &ParsedShader, res: &VmResources<'_>, opnd: &Operand) -> [u32; 4] {
        let base = self.read_operand_base(shader, res, opnd);
        let sw = opnd.swizzle_4();
        let mut out = [base[sw[0] as usize], base[sw[1] as usize], base[sw[2] as usize], base[sw[3] as usize]];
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

    fn read_src_i32(&self, shader: &ParsedShader, res: &VmResources<'_>, opnd: &Operand) -> [i32; 4] {
        let u = self.read_src_u32(shader, res, opnd);
        [u[0] as i32, u[1] as i32, u[2] as i32, u[3] as i32]
    }

    fn read_src_f32(&self, shader: &ParsedShader, res: &VmResources<'_>, opnd: &Operand) -> [f32; 4] {
        let base = self.read_operand_base(shader, res, opnd);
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

    fn read_src_raw_with_fmod(&self, shader: &ParsedShader, res: &VmResources<'_>, opnd: &Operand) -> [u32; 4] {
        if opnd.src_modifier() != 0 {
            let f = self.read_src_f32(shader, res, opnd);
            [f[0].to_bits(), f[1].to_bits(), f[2].to_bits(), f[3].to_bits()]
        } else {
            let base = self.read_operand_base(shader, res, opnd);
            let sw = opnd.swizzle_4();
            [base[sw[0] as usize], base[sw[1] as usize], base[sw[2] as usize], base[sw[3] as usize]]
        }
    }

    fn write_dst_f_or_u(
        &mut self,
        shader: &ParsedShader,
        res: &VmResources<'_>,
        dst: &Operand,
        vals: [u32; 4],
        sat: bool,
    ) -> Result<(), String> {
        if sat {
            let f = std::array::from_fn(|i| f32::from_bits(vals[i]).clamp(0.0, 1.0).to_bits());
            self.write_dst_u32(shader, res, dst, f)
        } else {
            self.write_dst_u32(shader, res, dst, vals)
        }
    }

    fn write_dst_f32(
        &mut self,
        shader: &ParsedShader,
        res: &VmResources<'_>,
        dst: &Operand,
        vals: [f32; 4],
        sat: bool,
    ) -> Result<(), String> {
        let u = std::array::from_fn(|i| {
            let v = if sat { vals[i].clamp(0.0, 1.0) } else { vals[i] };
            v.to_bits()
        });
        self.write_dst_u32(shader, res, dst, u)
    }

    fn write_dst_u32(
        &mut self,
        shader: &ParsedShader,
        res: &VmResources<'_>,
        dst: &Operand,
        vals: [u32; 4],
    ) -> Result<(), String> {
        if dst.reg_type == RT_NULL {
            return Ok(());
        }
        let mask = dst.write_mask();
        let target: &mut [u32; 4] = match dst.reg_type {
            RT_TEMP => {
                let idx0 = dst
                    .indices
                    .first()
                    .ok_or("SM5 VM: temp destination missing register index")?;
                let r = self.resolve_idx(shader, res, idx0)? as usize;
                if r >= 4096 {
                    return Err(format!("SM5 VM: temp register r{r} exceeds SM5 limit (4096)"));
                }
                if r >= self.temps.len() {
                    self.temps.resize(r + 1, [0; 4]);
                }
                &mut self.temps[r]
            }
            RT_OUTPUT => {
                let idx0 = dst
                    .indices
                    .first()
                    .ok_or("SM5 VM: output destination missing register index")?;
                let r = self.resolve_idx(shader, res, idx0)? as usize;
                if r >= 64 {
                    return Err(format!("SM5 VM: output register o{r} exceeds limit (64)"));
                }
                if r >= self.outputs.len() {
                    self.outputs.resize(r + 1, [0; 4]);
                }
                &mut self.outputs[r]
            }
            RT_INDEXABLE_TEMP => {
                let idx0 = dst
                    .indices
                    .first()
                    .ok_or("SM5 VM: indexable temp destination missing array id")?;
                let idx1 = dst
                    .indices
                    .get(1)
                    .ok_or("SM5 VM: indexable temp destination missing element index")?;
                let id = self.resolve_idx(shader, res, idx0)?;
                let elem = self.resolve_idx(shader, res, idx1)? as usize;
                // D3D11 SM5 semantics: writes to undeclared or out-of-bounds indexable temp
                // elements (including negative dynamic indices like 0xFFFF_FFFF) are silently dropped.
                let Some(vec) = self.x_temps.get_mut(&id) else {
                    return Ok(());
                };
                let Some(slot) = vec.get_mut(elem) else {
                    return Ok(());
                };
                slot
            }
            other => {
                return Err(format!("SM5 VM: unsupported destination register type {other:#x}"));
            }
        };
        for c in 0..4 {
            if (mask & (1 << c)) != 0 {
                target[c] = vals[c];
            }
        }
        Ok(())
    }

    fn load_srv_raw(&self, res: &VmResources<'_>, slot: usize, byte_off: usize) -> [u32; 4] {
        let Some(Some(VmSrv::Buffer { bytes, first_element, num_elements, .. })) = res.srvs.get(slot) else {
            return [0; 4];
        };
        let base = (*first_element as usize).saturating_mul(4);
        let limit = base.saturating_add((*num_elements as usize).saturating_mul(4)).min(bytes.len());
        let mut out = [0u32; 4];
        for c in 0..4 {
            let off = base.saturating_add(byte_off).saturating_add(c * 4);
            if off + 4 <= limit {
                out[c] = rd_u32(bytes, off).unwrap_or(0);
            }
        }
        out
    }

    fn load_srv_structured(&self, res: &VmResources<'_>, slot: usize, elem_idx: usize, elem_off: usize) -> [u32; 4] {
        let Some(Some(VmSrv::Buffer { bytes, first_element, num_elements, stride, .. })) = res.srvs.get(slot) else {
            return [0; 4];
        };
        if elem_idx >= *num_elements as usize || *stride == 0 {
            return [0; 4];
        }
        let s = *stride as usize;
        let elem_base = (*first_element as usize).saturating_add(elem_idx).saturating_mul(s);
        let mut out = [0u32; 4];
        for c in 0..4 {
            let off = elem_base.saturating_add(elem_off).saturating_add(c * 4);
            if elem_off + c * 4 + 4 <= s && off + 4 <= bytes.len() {
                out[c] = rd_u32(bytes, off).unwrap_or(0);
            }
        }
        out
    }

    fn load_srv_typed(&self, res: &VmResources<'_>, slot: usize, coord: [u32; 4]) -> [u32; 4] {
        match res.srvs.get(slot).and_then(|s| s.as_ref()) {
            Some(VmSrv::Buffer { bytes, first_element, num_elements, format, .. }) => {
                let idx = coord[0];
                if idx >= *num_elements {
                    return [0; 4];
                }
                let bpe = d3d12_metal::format::info(*format).bytes as usize;
                if bpe == 0 {
                    return [0; 4];
                }
                let off = (*first_element as usize).saturating_add(idx as usize).saturating_mul(bpe);
                if off >= bytes.len() {
                    return [0; 4];
                }
                let end = (off + bpe).min(bytes.len());
                decode_format_texel(&bytes[off..end], *format)
            }
            Some(VmSrv::Texture2D { bytes, width, height, row_pitch, format }) => {
                let x = coord[0];
                let y = coord[1];
                if x >= *width || y >= *height {
                    return [0; 4];
                }
                let bpe = d3d12_metal::format::info(*format).bytes as usize;
                if bpe == 0 {
                    return [0; 4];
                }
                let off = (y as usize).saturating_mul(*row_pitch as usize).saturating_add((x as usize).saturating_mul(bpe));
                if off >= bytes.len() {
                    return [0; 4];
                }
                let end = (off + bpe).min(bytes.len());
                decode_format_texel(&bytes[off..end], *format)
            }
            None => [0; 4],
        }
    }

    fn sample_srv_2d_nearest(&self, res: &VmResources<'_>, slot: usize, u: f32, v: f32) -> [u32; 4] {
        let Some(Some(VmSrv::Texture2D { width, height, .. })) = res.srvs.get(slot) else {
            return [0; 4];
        };
        if *width == 0 || *height == 0 {
            return [0; 4];
        }
        let x = (u.clamp(0.0, 1.0) * (*width as f32)).floor().min((*width - 1) as f32) as u32;
        let y = (v.clamp(0.0, 1.0) * (*height as f32)).floor().min((*height - 1) as f32) as u32;
        self.load_srv_typed(res, slot, [x, y, 0, 0])
    }
}

/// Convert GS emitted stream vertices (with `None` cut markers) into complete flat primitives
/// according to `output_topology` (`SM4_OUTPUT_PT_POINTLIST`, `LINESTRIP`, `TRIANGLESTRIP`).
/// Returns `(verts_per_primitive, flat_vertex_register_arrays)`.
pub fn assemble_gs_stream_primitives(
    output_topology: u32,
    stream_verts: &[Option<Vec<[u32; 4]>>],
) -> (usize, Vec<Vec<[u32; 4]>>) {
    let mut out = Vec::new();
    match output_topology {
        SM4_OUTPUT_PT_POINTLIST => {
            for v in stream_verts.iter().flatten() {
                out.push(v.clone());
            }
            (1, out)
        }
        SM4_OUTPUT_PT_LINESTRIP => {
            let mut prev: Option<&Vec<[u32; 4]>> = None;
            for item in stream_verts {
                match item {
                    None => prev = None,
                    Some(v) => {
                        if let Some(p) = prev {
                            out.push(p.clone());
                            out.push(v.clone());
                        }
                        prev = Some(v);
                    }
                }
            }
            (2, out)
        }
        SM4_OUTPUT_PT_TRIANGLESTRIP => {
            let mut strip_len = 0usize;
            let mut v0: Option<&Vec<[u32; 4]>> = None;
            let mut v1: Option<&Vec<[u32; 4]>> = None;
            for item in stream_verts {
                match item {
                    None => {
                        strip_len = 0;
                        v0 = None;
                        v1 = None;
                    }
                    Some(v) => {
                        if strip_len >= 2 {
                            if let (Some(a), Some(b)) = (v0, v1) {
                                if (strip_len - 2) & 1 == 0 {
                                    out.push(a.clone());
                                    out.push(b.clone());
                                    out.push(v.clone());
                                } else {
                                    out.push(b.clone());
                                    out.push(a.clone());
                                    out.push(v.clone());
                                }
                            }
                        }
                        v0 = v1;
                        v1 = Some(v);
                        strip_len += 1;
                    }
                }
            }
            (3, out)
        }
        _ => (0, out),
    }
}

pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = ((h >> 10) & 0x1F) as u32;
    let frac = (h & 0x03FF) as u32;
    let bits = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut e = 127u32 - 14;
            let mut m = frac;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (frac << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (frac << 13)
    };
    f32::from_bits(bits)
}

pub fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let frac = bits & 0x007f_ffff;
    if exp == 255 {
        return sign | 0x7c00 | if frac != 0 { ((frac >> 13) as u16).max(1) } else { 0 };
    }
    let new_exp = exp - 127 + 15;
    if new_exp >= 31 {
        return sign | 0x7c00;
    }
    if new_exp <= 0 {
        if new_exp < -10 {
            return sign;
        }
        let m = (frac | 0x0080_0000) >> (14 - new_exp);
        return sign | (m as u16);
    }
    sign | ((new_exp as u16) << 10) | ((frac >> 13) as u16)
}

/// Decode one typed DXGI element (vertex attribute or buffer/texture texel) into 4 x 32-bit words.
pub fn decode_format_texel(slice: &[u8], format: u32) -> [u32; 4] {
    let one_f = 1.0f32.to_bits();
    match format {
        1..=4 => [
            rd_u32(slice, 0).unwrap_or(0),
            rd_u32(slice, 4).unwrap_or(0),
            rd_u32(slice, 8).unwrap_or(0),
            rd_u32(slice, 12).unwrap_or(0),
        ],
        5 | 6 => [
            rd_u32(slice, 0).unwrap_or(0),
            rd_u32(slice, 4).unwrap_or(0),
            rd_u32(slice, 8).unwrap_or(0),
            one_f,
        ],
        7 | 8 => [
            rd_u32(slice, 0).unwrap_or(0),
            rd_u32(slice, 4).unwrap_or(0),
            rd_u32(slice, 8).unwrap_or(0),
            1,
        ],
        10 => [
            f16_to_f32(rd_u16(slice, 0).unwrap_or(0)).to_bits(),
            f16_to_f32(rd_u16(slice, 2).unwrap_or(0)).to_bits(),
            f16_to_f32(rd_u16(slice, 4).unwrap_or(0)).to_bits(),
            f16_to_f32(rd_u16(slice, 6).unwrap_or(0)).to_bits(),
        ],
        11 => [
            (rd_u16(slice, 0).unwrap_or(0) as f32 / 65535.0).to_bits(),
            (rd_u16(slice, 2).unwrap_or(0) as f32 / 65535.0).to_bits(),
            (rd_u16(slice, 4).unwrap_or(0) as f32 / 65535.0).to_bits(),
            (rd_u16(slice, 6).unwrap_or(0) as f32 / 65535.0).to_bits(),
        ],
        12 => [
            rd_u16(slice, 0).unwrap_or(0) as u32,
            rd_u16(slice, 2).unwrap_or(0) as u32,
            rd_u16(slice, 4).unwrap_or(0) as u32,
            rd_u16(slice, 6).unwrap_or(0) as u32,
        ],
        13 => [
            ((rd_u16(slice, 0).unwrap_or(0) as i16) as f32 / 32767.0).clamp(-1.0, 1.0).to_bits(),
            ((rd_u16(slice, 2).unwrap_or(0) as i16) as f32 / 32767.0).clamp(-1.0, 1.0).to_bits(),
            ((rd_u16(slice, 4).unwrap_or(0) as i16) as f32 / 32767.0).clamp(-1.0, 1.0).to_bits(),
            ((rd_u16(slice, 6).unwrap_or(0) as i16) as f32 / 32767.0).clamp(-1.0, 1.0).to_bits(),
        ],
        14 => [
            (rd_u16(slice, 0).unwrap_or(0) as i16) as i32 as u32,
            (rd_u16(slice, 2).unwrap_or(0) as i16) as i32 as u32,
            (rd_u16(slice, 4).unwrap_or(0) as i16) as i32 as u32,
            (rd_u16(slice, 6).unwrap_or(0) as i16) as i32 as u32,
        ],
        15 | 16 => [rd_u32(slice, 0).unwrap_or(0), rd_u32(slice, 4).unwrap_or(0), 0, one_f],
        17 | 18 => [rd_u32(slice, 0).unwrap_or(0), rd_u32(slice, 4).unwrap_or(0), 0, 1],
        28 | 29 => [
            (*slice.first().unwrap_or(&0) as f32 / 255.0).to_bits(),
            (*slice.get(1).unwrap_or(&0) as f32 / 255.0).to_bits(),
            (*slice.get(2).unwrap_or(&0) as f32 / 255.0).to_bits(),
            (*slice.get(3).unwrap_or(&255) as f32 / 255.0).to_bits(),
        ],
        30 => [
            *slice.first().unwrap_or(&0) as u32,
            *slice.get(1).unwrap_or(&0) as u32,
            *slice.get(2).unwrap_or(&0) as u32,
            *slice.get(3).unwrap_or(&0) as u32,
        ],
        31 => [
            ((*slice.first().unwrap_or(&0) as i8) as f32 / 127.0).clamp(-1.0, 1.0).to_bits(),
            ((*slice.get(1).unwrap_or(&0) as i8) as f32 / 127.0).clamp(-1.0, 1.0).to_bits(),
            ((*slice.get(2).unwrap_or(&0) as i8) as f32 / 127.0).clamp(-1.0, 1.0).to_bits(),
            ((*slice.get(3).unwrap_or(&0) as i8) as f32 / 127.0).clamp(-1.0, 1.0).to_bits(),
        ],
        32 => [
            (*slice.first().unwrap_or(&0) as i8) as i32 as u32,
            (*slice.get(1).unwrap_or(&0) as i8) as i32 as u32,
            (*slice.get(2).unwrap_or(&0) as i8) as i32 as u32,
            (*slice.get(3).unwrap_or(&0) as i8) as i32 as u32,
        ],
        34 => [
            f16_to_f32(rd_u16(slice, 0).unwrap_or(0)).to_bits(),
            f16_to_f32(rd_u16(slice, 2).unwrap_or(0)).to_bits(),
            0,
            one_f,
        ],
        35 => [
            (rd_u16(slice, 0).unwrap_or(0) as f32 / 65535.0).to_bits(),
            (rd_u16(slice, 2).unwrap_or(0) as f32 / 65535.0).to_bits(),
            0,
            one_f,
        ],
        36 => [rd_u16(slice, 0).unwrap_or(0) as u32, rd_u16(slice, 2).unwrap_or(0) as u32, 0, 1],
        37 => [
            ((rd_u16(slice, 0).unwrap_or(0) as i16) as f32 / 32767.0).clamp(-1.0, 1.0).to_bits(),
            ((rd_u16(slice, 2).unwrap_or(0) as i16) as f32 / 32767.0).clamp(-1.0, 1.0).to_bits(),
            0,
            one_f,
        ],
        38 => [
            (rd_u16(slice, 0).unwrap_or(0) as i16) as i32 as u32,
            (rd_u16(slice, 2).unwrap_or(0) as i16) as i32 as u32,
            0,
            1,
        ],
        39 | 41 => [rd_u32(slice, 0).unwrap_or(0), 0, 0, one_f],
        42 | 43 => [rd_u32(slice, 0).unwrap_or(0), 0, 0, 1],
        // 2-byte R8G8_* formats
        48 | 49 => [
            (*slice.first().unwrap_or(&0) as f32 / 255.0).to_bits(),
            (*slice.get(1).unwrap_or(&0) as f32 / 255.0).to_bits(),
            0,
            one_f,
        ],
        50 => [
            *slice.first().unwrap_or(&0) as u32,
            *slice.get(1).unwrap_or(&0) as u32,
            0,
            1,
        ],
        51 => [
            ((*slice.first().unwrap_or(&0) as i8) as f32 / 127.0).clamp(-1.0, 1.0).to_bits(),
            ((*slice.get(1).unwrap_or(&0) as i8) as f32 / 127.0).clamp(-1.0, 1.0).to_bits(),
            0,
            one_f,
        ],
        52 => [
            (*slice.first().unwrap_or(&0) as i8) as i32 as u32,
            (*slice.get(1).unwrap_or(&0) as i8) as i32 as u32,
            0,
            1,
        ],
        // 2-byte R16_* formats
        53 | 54 => [f16_to_f32(rd_u16(slice, 0).unwrap_or(0)).to_bits(), 0, 0, one_f],
        55 | 56 => [(rd_u16(slice, 0).unwrap_or(0) as f32 / 65535.0).to_bits(), 0, 0, one_f],
        57 => [rd_u16(slice, 0).unwrap_or(0) as u32, 0, 0, 1],
        58 => [((rd_u16(slice, 0).unwrap_or(0) as i16) as f32 / 32767.0).clamp(-1.0, 1.0).to_bits(), 0, 0, one_f],
        59 => [(rd_u16(slice, 0).unwrap_or(0) as i16) as i32 as u32, 0, 0, 1],
        // 1-byte R8_* / A8_* formats
        60 | 61 => [(*slice.first().unwrap_or(&0) as f32 / 255.0).to_bits(), 0, 0, one_f],
        62 => [*slice.first().unwrap_or(&0) as u32, 0, 0, 1],
        63 => [((*slice.first().unwrap_or(&0) as i8) as f32 / 127.0).clamp(-1.0, 1.0).to_bits(), 0, 0, one_f],
        64 => [(*slice.first().unwrap_or(&0) as i8) as i32 as u32, 0, 0, 1],
        65 => [0, 0, 0, (*slice.first().unwrap_or(&0) as f32 / 255.0).to_bits()],
        87 | 91 => [
            (*slice.get(2).unwrap_or(&0) as f32 / 255.0).to_bits(),
            (*slice.get(1).unwrap_or(&0) as f32 / 255.0).to_bits(),
            (*slice.first().unwrap_or(&0) as f32 / 255.0).to_bits(),
            (*slice.get(3).unwrap_or(&255) as f32 / 255.0).to_bits(),
        ],
        _ => {
            let mut raw = [0u8; 16];
            let n = slice.len().min(16);
            raw[..n].copy_from_slice(&slice[..n]);
            [
                u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
                u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
                u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
                u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
            ]
        }
    }
}

#[cfg(test)]
pub(crate) fn build_ifce_chunk(
    class_types: &[(&str, u16, u16, u16, u16)], // (name, id, cb_stride, tex, samp)
    class_instances: &[(&str, u16, u16, u16, u16, u16)], // (name, type_id, cb, cb_off, tex, samp)
    interface_slots: &[(u32, &[u16], &[u32])], // (slot_span, type_ids, table_ids)
) -> Vec<u8> {
    let total_slots: u32 = interface_slots.iter().map(|s| s.0).sum();
    let class_type_off = 28usize;
    let class_inst_off = class_type_off + class_types.len() * 12;
    let iface_slot_off = class_inst_off + class_instances.len() * 16;
    let mut data_cursor = iface_slot_off + interface_slots.len() * 16;

    // Collect trailing variable-length blobs (slot type/table arrays + NUL-terminated names).
    let mut tail = Vec::new();
    let mut slot_offs = Vec::with_capacity(interface_slots.len());
    for &(_, tids, tbls) in interface_slots {
        let tid_off = data_cursor + tail.len();
        for &t in tids {
            tail.extend_from_slice(&t.to_le_bytes());
        }
        while tail.len() % 4 != 0 {
            tail.push(0);
        }
        let tbl_off = data_cursor + tail.len();
        for &t in tbls {
            tail.extend_from_slice(&t.to_le_bytes());
        }
        slot_offs.push((tid_off as u32, tbl_off as u32));
    }
    let mut type_name_offs = Vec::with_capacity(class_types.len());
    for &(name, ..) in class_types {
        type_name_offs.push((data_cursor + tail.len()) as u32);
        tail.extend_from_slice(name.as_bytes());
        tail.push(0);
    }
    let mut inst_name_offs = Vec::with_capacity(class_instances.len());
    for &(name, ..) in class_instances {
        inst_name_offs.push((data_cursor + tail.len()) as u32);
        tail.extend_from_slice(name.as_bytes());
        tail.push(0);
    }
    while tail.len() % 4 != 0 {
        tail.push(0);
    }
    let _ = &mut data_cursor;

    let mut out = Vec::with_capacity(iface_slot_off + interface_slots.len() * 16 + tail.len());
    // 28-byte header
    for w in [
        class_instances.len() as u32,
        class_types.len() as u32,
        interface_slots.len() as u32,
        total_slots,
        0u32,
        class_type_off as u32,
        iface_slot_off as u32,
    ] {
        out.extend_from_slice(&w.to_le_bytes());
    }
    // ClassTypes (12B each)
    for (i, &(_, id, cb_stride, tex, samp)) in class_types.iter().enumerate() {
        out.extend_from_slice(&type_name_offs[i].to_le_bytes());
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&cb_stride.to_le_bytes());
        out.extend_from_slice(&tex.to_le_bytes());
        out.extend_from_slice(&samp.to_le_bytes());
    }
    // ClassInstances (16B each)
    for (i, &(_, tid, cb, cb_off, tex, samp)) in class_instances.iter().enumerate() {
        out.extend_from_slice(&inst_name_offs[i].to_le_bytes());
        out.extend_from_slice(&tid.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&cb.to_le_bytes());
        out.extend_from_slice(&cb_off.to_le_bytes());
        out.extend_from_slice(&tex.to_le_bytes());
        out.extend_from_slice(&samp.to_le_bytes());
    }
    // InterfaceSlots (16B each)
    for (i, &(span, tids, _)) in interface_slots.iter().enumerate() {
        out.extend_from_slice(&span.to_le_bytes());
        out.extend_from_slice(&(tids.len() as u32).to_le_bytes());
        out.extend_from_slice(&slot_offs[i].0.to_le_bytes());
        out.extend_from_slice(&slot_offs[i].1.to_le_bytes());
    }
    out.extend_from_slice(&tail);
    out
}
