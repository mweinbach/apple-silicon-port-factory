//! Dynamic DLSS 4.5 (rrlite preset M / L) weight extractor and validator.
//!
//! Reads NVIDIA's user-supplied `nvngx_dlss.dll` (310.7+ / 310.9.16), locates
//! the rrlite descriptor-initializer routine, model constants, and 4 KiB
//! dither table dynamically from the PE image (no version-locked RVAs and no
//! embedded NVIDIA weights or binaries), verifies every descriptor count and
//! confirms that all matrix elements lie on the finite OCP E4M3FN grid, and
//! emits 256-byte-aligned output-major (`[N][K]`, `K` contiguous) E4M3FN byte
//! matrices plus FP16 vectors in natural channel order.

use std::collections::HashMap;
use std::path::Path;

use crate::metal::nr::numeric::{e4m3_from_f16_bits, e4m3_to_f32_zero_nan, f16_bits, f16_to_f32, sha256_hex};

/// SHA-256 of NVIDIA's public `nvngx_dlss.dll` 310.9.16 (used only for
/// diagnostic labeling and the optional local verification test).
pub const KNOWN_310_9_16_SHA256: &str =
    "d00b5b0ab29c3ca101b70c3a5ecb3a01b7ef33766a3383a28a18623083e6123e";

/// Supported DLSS 4.5 rrlite Super Resolution presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Preset {
    /// Preset M (NGX render preset 13): folded 128->64 input embedding and
    /// folded 64->128 expansion; 3x3 Gaussian reconstruction; default for
    /// Quality / Balanced / Performance.
    M,
    /// Preset L (NGX render preset 12): unfolded pixel-resolution C=32 Swin
    /// input and expansion blocks; 4x4 Gaussian reconstruction; used for
    /// Ultra Performance (or when requested explicitly).
    L,
}

impl Preset {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "m" | "preset_m" | "rrlite" | "13" => Some(Self::M),
            "l" | "preset_l" | "unfolded" | "12" => Some(Self::L),
            _ => None,
        }
    }

    pub fn from_ngx_hint(hint: u32) -> Option<Self> {
        match hint {
            12 => Some(Self::L),
            13 => Some(Self::M),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::M => "M",
            Self::L => "L",
        }
    }
}

/// User-facing preset selection mode (`PORT_DLSS45_PRESET`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresetMode {
    /// Honor the game's NGX/Streamline preset hint (12 -> L, 13 -> M), else
    /// pick L at Ultra Performance scale (`>= 2.75x`) and M otherwise.
    #[default]
    Auto,
    Fixed(Preset),
}

impl PresetMode {
    pub fn parse(raw: &str) -> Self {
        match Preset::parse(raw) {
            Some(p) => Self::Fixed(p),
            None => Self::Auto,
        }
    }

    pub fn resolve(self, hint: u32, render_w: u32, render_h: u32, out_w: u32, out_h: u32) -> Preset {
        match self {
            Self::Fixed(p) => p,
            Self::Auto => {
                if let Some(p) = Preset::from_ngx_hint(hint) {
                    return p;
                }
                let sx = out_w as f32 / render_w.max(1) as f32;
                let sy = out_h as f32 / render_h.max(1) as f32;
                if sx >= 2.75 || sy >= 2.75 {
                    Preset::L
                } else {
                    Preset::M
                }
            }
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fixed(p) => p.as_str(),
        }
    }
}

/// Matrix-multiplication execution precision (`PORT_DLSS45_PRECISION`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Precision {
    /// Metal 4.1 MPP `metal_fp8_e4m3_format` `matmul2d` (macOS/iOS 27+).
    Fast,
    /// Metal 4.0+ MPP `half` `matmul2d` over widened exact E4M3 weights.
    Half,
    /// Scalar IEEE binary16 K32-rounded reference matching `swin_model.py`.
    Exact,
    /// Pick `Fast` when compiled/available, else `Half`, else `Exact`.
    #[default]
    Auto,
}

impl Precision {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "fast" | "fp8" | "e4m3" => Some(Self::Fast),
            "half" | "fp16" | "f16" => Some(Self::Half),
            "exact" | "ref" | "scalar" => Some(Self::Exact),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fast => "fast",
            Self::Half => "half",
            Self::Exact => "exact",
        }
    }
}

/// HDR exposure-normalization policy (`PORT_DLSS45_EXPOSURE`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExposureMode {
    /// Honor the game's 1x1 exposure texture, `pre_exposure`, and `exposure_scale`
    /// when supplied (i.e. `!auto_exposure && exposure.is_some()` or non-unit
    /// `pre_exposure`/`exposure_scale`); otherwise run internal auto-exposure.
    #[default]
    Auto,
    /// Strictly match NVIDIA's 310.9.16 rrlite M/L runtime: always run internal
    /// auto-exposure on HDR inputs, ignoring external exposure textures and
    /// `pre_exposure`/`exposure_scale`.
    Internal,
    /// Always apply `pre_exposure`/`exposure_scale` and prefer an external 1x1
    /// exposure texture when bound.
    Game,
}

impl ExposureMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "internal" | "nvidia" | "rrlite" => Some(Self::Internal),
            "game" | "external" => Some(Self::Game),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Internal => "internal",
            Self::Game => "game",
        }
    }
}

/// Per-preset scalar constants extracted from `nvngx_dlss.dll`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelConstants {
    pub change_scale: f32,
    pub change_gain: f32,
    pub dec0_sigma: f32,
    pub dec0_rho: f32,
    pub post_gain: f32,
}

/// Byte offsets into the FP8 weight buffer (`w8`) and half-element offsets into
/// the FP16 vector buffer (`w16`) for one Swin layer.
///
/// Every matrix in `w8` is stored output-major (`[N][K]`, `K` contiguous):
/// - `q`, `v`: `[heads][32][C]`
/// - `wo`: `[heads][C][32]` (per-head contiguous so each head projects directly)
/// - `w1`: `[NC * 32][C]`
/// - `w2`: `[C][NC * 32]` (contiguous along `K` across MLP chunks)
/// - `merge_w`: `[NPM][4 * C]`
/// - `expand_w`: `[4 * C][CIN]`
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuLayer {
    pub c: u32,
    pub heads: u32,
    pub nc: u32,
    pub npm: u32,
    pub cin: u32,
    // FP8 byte offsets into `w8` (256-byte aligned; also element offsets when
    // `w8` is widened to `half` in `Precision::Half`).
    pub q: u32,
    pub v: u32,
    pub wo: u32,
    pub w1: u32,
    pub w2: u32,
    pub merge_w: u32,
    pub expand_w: u32,
    // Half-element offsets into `w16` (256-byte aligned -> multiple of 128).
    pub g1: u32,
    pub bo: u32,
    pub g2: u32,
    pub b2: u32,
    pub attn_bias: u32,
    pub b1: u32,
    pub merge_b: u32,
    pub expand_b: u32,
}

const _: () = assert!(std::mem::size_of::<GpuLayer>() == 80);

/// Extracted CPU-side weights for one preset (`M` or `L`).
#[derive(Clone, Debug)]
pub struct Dlss45Weights {
    pub preset: Preset,
    pub dll_sha256: String,
    pub constants: ModelConstants,
    /// Lossless OCP E4M3FN byte matrices (256-byte aligned per tensor).
    pub w8: Vec<u8>,
    /// IEEE binary16 vectors, biases, attention relative biases, and dither table
    /// (256-byte aligned per tensor).
    pub w16: Vec<u16>,
    /// Indices `0..10`: `enc1`, `enc2`, `tube` x6, `dec2`, `dec1`.
    /// Indices `10..12`: Preset L `enc0_l` and `dec0_l` (zeroed for M).
    pub layers: [GpuLayer; 12],
    /// Preset M `enc0` `[64][96]` (80 active + 16 trailing zeros) in `w8`.
    pub enc0_w: u32,
    /// Preset M `enc0` `[64]` bias in `w16`.
    pub enc0_b: u32,
    /// Preset M `dec0` `[96][64]` (4x20 used rows + 16 trailing zeros) in `w8`.
    pub dec0_w: u32,
    /// Preset M `dec0` `[96]` bias in `w16`.
    pub dec0_b: u32,
    /// Preset L embedding `W1` `[32][32]` (20 active + 12 trailing zeros) in `w8`.
    pub emb_w1: u32,
    /// Preset L embedding `b1` `[32]` in `w16`.
    pub emb_b1: u32,
    /// Preset L embedding `W2` `[32][32]` in `w8`.
    pub emb_w2: u32,
    /// Preset L embedding `b2` `[32]` in `w16`.
    pub emb_b2: u32,
    /// 8 x 256 `u16` dither table offset (in `u16` elements) into `w16`.
    pub dither: u32,
}

impl Dlss45Weights {
    pub fn w8_sha256(&self) -> String {
        sha256_hex(&self.w8)
    }

    pub fn w16_sha256(&self) -> String {
        let mut bytes = Vec::with_capacity(self.w16.len() * 2);
        for &h in &self.w16 {
            bytes.extend_from_slice(&h.to_le_bytes());
        }
        sha256_hex(&bytes)
    }

    /// Widen every OCP E4M3FN byte in `w8` to its exact IEEE binary16 bits
    /// (for the Metal 4.0 `Precision::Half` MPP path).
    pub fn widen_w8_to_f16(&self) -> Vec<u16> {
        let mut lut = [0u16; 256];
        for (i, slot) in lut.iter_mut().enumerate() {
            *slot = f16_bits(e4m3_to_f32_zero_nan(i as u8));
        }
        self.w8.iter().map(|&b| lut[b as usize]).collect()
    }
}

/// Summary returned by [`inspect_dll`] for CLI inspection without a GPU.
#[derive(Clone, Debug)]
pub struct DllInspection {
    pub sha256: String,
    pub is_known_310_9_16: bool,
    pub file_bytes: usize,
    pub init_fn_rva: u32,
    pub dither_rva: u32,
    pub dither_sha256: String,
    pub m_constants: ModelConstants,
    pub l_constants: ModelConstants,
    pub m_w8_bytes: usize,
    pub m_w16_bytes: usize,
    pub m_w8_sha256: String,
    pub m_w16_sha256: String,
    pub l_w8_bytes: usize,
    pub l_w16_bytes: usize,
    pub l_w8_sha256: String,
    pub l_w16_sha256: String,
}

#[derive(Clone, Copy)]
struct Section {
    rva: u32,
    vsize: u32,
    raw_off: u32,
    raw_size: u32,
    characteristics: u32,
}

const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;

struct PeFile {
    bytes: Vec<u8>,
    sections: Vec<Section>,
    sha256: String,
}

impl PeFile {
    fn from_bytes(bytes: Vec<u8>, label: &str) -> Result<Self, String> {
        if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
            return Err(format!("{label}: not a PE file"));
        }
        let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
        if pe.checked_add(24).is_none_or(|e| e > bytes.len()) || &bytes[pe..pe + 4] != b"PE\0\0" {
            return Err(format!("{label}: invalid PE header"));
        }
        let machine = u16::from_le_bytes(bytes[pe + 4..pe + 6].try_into().unwrap());
        if machine != 0x8664 {
            return Err(format!("{label}: expected x86-64 PE (machine {machine:#x})"));
        }
        let nsec = u16::from_le_bytes(bytes[pe + 6..pe + 8].try_into().unwrap()) as usize;
        let opt = u16::from_le_bytes(bytes[pe + 20..pe + 22].try_into().unwrap()) as usize;
        let st = pe + 24 + opt;
        if nsec == 0 || st.checked_add(nsec * 40).is_none_or(|e| e > bytes.len()) {
            return Err(format!("{label}: truncated PE section table"));
        }
        let mut sections = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let o = st + i * 40;
            sections.push(Section {
                vsize: u32::from_le_bytes(bytes[o + 8..o + 12].try_into().unwrap()),
                rva: u32::from_le_bytes(bytes[o + 12..o + 16].try_into().unwrap()),
                raw_size: u32::from_le_bytes(bytes[o + 16..o + 20].try_into().unwrap()),
                raw_off: u32::from_le_bytes(bytes[o + 20..o + 24].try_into().unwrap()),
                characteristics: u32::from_le_bytes(bytes[o + 36..o + 40].try_into().unwrap()),
            });
        }
        let sha256 = sha256_hex(&bytes);
        Ok(Self { bytes, sections, sha256 })
    }

    fn load(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("dlss45: read {}: {e}", path.display()))?;
        Self::from_bytes(bytes, &path.display().to_string())
    }

    fn find_section(&self, rva: u32) -> Option<Section> {
        self.sections
            .iter()
            .copied()
            .find(|s| rva >= s.rva && rva < s.rva.saturating_add(s.vsize.max(s.raw_size)))
    }

    fn section_raw(&self, s: Section) -> &[u8] {
        let start = s.raw_off as usize;
        let end = start.saturating_add(s.raw_size as usize).min(self.bytes.len());
        if start >= end {
            &[]
        } else {
            &self.bytes[start..end]
        }
    }

    /// Read `len` bytes starting at `rva`; bytes in a section's virtual-only
    /// BSS tail (`vsize > raw_size`) read as zero.
    fn read_bytes(&self, rva: u32, len: usize) -> Result<Vec<u8>, String> {
        let Some(s) = self.find_section(rva) else {
            return Err(format!("dlss45: RVA {rva:#x} outside PE sections"));
        };
        let rel = (rva - s.rva) as usize;
        let virt_end = s.vsize.max(s.raw_size) as usize;
        if rel.checked_add(len).is_none_or(|e| e > virt_end) {
            return Err(format!("dlss45: RVA {rva:#x}+{len:#x} crosses end of PE section"));
        }
        let mut out = vec![0u8; len];
        let raw_end = s.raw_size.min(virt_end as u32) as usize;
        if rel < raw_end {
            let avail = (raw_end - rel).min(len);
            let fo = s.raw_off as usize + rel;
            if fo.checked_add(avail).is_none_or(|e| e > self.bytes.len()) {
                return Err(format!("dlss45: RVA {rva:#x} past end of file"));
            }
            out[..avail].copy_from_slice(&self.bytes[fo..fo + avail]);
        }
        Ok(out)
    }

    fn read_u16s(&self, rva: u32, count: usize) -> Result<Vec<u16>, String> {
        let bytes = self.read_bytes(rva, count * 2)?;
        let mut out = Vec::with_capacity(count);
        for chunk in bytes.chunks_exact(2) {
            out.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        Ok(out)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct DescEntry {
    count: Option<u32>,
    rva: Option<u32>,
}

struct ScannedDll {
    init_fn_rva: u32,
    dither_rva: u32,
    l_entries: HashMap<(u8, u8), DescEntry>,
    m_entries: HashMap<(u8, u8), DescEntry>,
    l_change: (f32, f32),
    m_change: (f32, f32),
}

const DESC_BASE_OFF: u32 = 0x120;
const DESC_STAGE_STRIDE: u32 = 0x150;
const DESC_MAX_STAGES: u32 = 17;

fn record_count(map: &mut HashMap<(u8, u8), DescEntry>, disp: u32, val: u32) {
    if disp < DESC_BASE_OFF {
        return;
    }
    let rel = disp - DESC_BASE_OFF;
    if rel % 16 == 0 {
        let stage = rel / DESC_STAGE_STRIDE;
        let field = (rel % DESC_STAGE_STRIDE) / 16;
        if stage < DESC_MAX_STAGES && field < 21 {
            map.entry((stage as u8, field as u8)).or_default().count = Some(val);
        }
    }
}

fn record_ptr(map: &mut HashMap<(u8, u8), DescEntry>, disp: u32, rva: u32) {
    if disp < DESC_BASE_OFF + 8 {
        return;
    }
    let rel = disp - (DESC_BASE_OFF + 8);
    if rel % 16 == 0 {
        let stage = rel / DESC_STAGE_STRIDE;
        let field = (rel % DESC_STAGE_STRIDE) / 16;
        if stage < DESC_MAX_STAGES && field < 21 {
            map.entry((stage as u8, field as u8)).or_default().rva = Some(rva);
        }
    }
}

/// Decode one straight-line preset branch of the rrlite descriptor initializer,
/// following an unconditional tail-merge `jmp`.
fn decode_desc_branch(code: &[u8], code_rva: u32, start: usize) -> HashMap<(u8, u8), DescEntry> {
    let mut map = HashMap::new();
    let mut regs = [0u32; 16];
    let mut reg_valid = [false; 16];
    let mut ip = start;
    let mut steps = 0usize;
    while ip < code.len() && steps < 4096 {
        steps += 1;
        let b0 = code[ip];
        // `ret` / `int3`
        if b0 == 0xc3 || b0 == 0xcc {
            break;
        }
        // `jmp rel32` (tail merge)
        if b0 == 0xe9 && ip + 5 <= code.len() {
            let rel = i32::from_le_bytes(code[ip + 1..ip + 5].try_into().unwrap()) as isize;
            let next = (ip as isize + 5).wrapping_add(rel);
            if next < 0 || next as usize >= code.len() {
                break;
            }
            ip = next as usize;
            continue;
        }
        // `jmp rel8`
        if b0 == 0xeb && ip + 2 <= code.len() {
            let rel = code[ip + 1] as i8 as isize;
            let next = (ip as isize + 2).wrapping_add(rel);
            if next < 0 || next as usize >= code.len() {
                break;
            }
            ip = next as usize;
            continue;
        }
        // `add rsp, imm8` (epilogue)
        if b0 == 0x48 && ip + 4 <= code.len() && code[ip + 1] == 0x83 && code[ip + 2] == 0xc4 {
            break;
        }
        // REX.W `lea r64, [rip + disp32]` (48/4c 8d modrm disp32, mod=0 rm=5)
        if (b0 == 0x48 || b0 == 0x4c) && ip + 7 <= code.len() && code[ip + 1] == 0x8d {
            let modrm = code[ip + 2];
            if (modrm & 0xc7) == 0x05 {
                let reg = (((b0 >> 2) & 1) << 3) | ((modrm >> 3) & 7);
                let disp = i32::from_le_bytes(code[ip + 3..ip + 7].try_into().unwrap()) as i64;
                let target = code_rva as i64 + (ip + 7) as i64 + disp;
                if target > 0 {
                    regs[reg as usize] = target as u32;
                    reg_valid[reg as usize] = true;
                }
                ip += 7;
                continue;
            }
        }
        // REX.W `mov [rcx + disp32/disp8], r64` (48/4c 89 modrm ...)
        if (b0 == 0x48 || b0 == 0x4c) && ip + 3 <= code.len() && code[ip + 1] == 0x89 {
            let modrm = code[ip + 2];
            let reg = ((((b0 >> 2) & 1) << 3) | ((modrm >> 3) & 7)) as usize;
            let md = modrm >> 6;
            let rm = modrm & 7;
            if rm == 1 && md == 2 && ip + 7 <= code.len() {
                let disp = u32::from_le_bytes(code[ip + 3..ip + 7].try_into().unwrap());
                if reg_valid[reg] {
                    record_ptr(&mut map, disp, regs[reg]);
                }
                ip += 7;
                continue;
            }
            if rm == 1 && md == 1 && ip + 4 <= code.len() {
                let disp = code[ip + 3] as u32;
                if reg_valid[reg] {
                    record_ptr(&mut map, disp, regs[reg]);
                }
                ip += 4;
                continue;
            }
        }
        // `mov dword ptr [rcx + disp32], imm32` (c7 81 disp32 imm32)
        if b0 == 0xc7 && ip + 10 <= code.len() && code[ip + 1] == 0x81 {
            let disp = u32::from_le_bytes(code[ip + 2..ip + 6].try_into().unwrap());
            let imm = u32::from_le_bytes(code[ip + 6..ip + 10].try_into().unwrap());
            record_count(&mut map, disp, imm);
            ip += 10;
            continue;
        }
        // `mov dword ptr [rcx + disp8], imm32` (c7 41 disp8 imm32)
        if b0 == 0xc7 && ip + 7 <= code.len() && code[ip + 1] == 0x41 {
            let disp = code[ip + 2] as u32;
            let imm = u32::from_le_bytes(code[ip + 3..ip + 7].try_into().unwrap());
            record_count(&mut map, disp, imm);
            ip += 7;
            continue;
        }
        // `xor r32, r32` (33 / 31)
        if (b0 == 0x31 || b0 == 0x33) && ip + 2 <= code.len() && (code[ip + 1] & 0xc0) == 0xc0 {
            let r1 = (code[ip + 1] & 7) as usize;
            let r2 = ((code[ip + 1] >> 3) & 7) as usize;
            if r1 == r2 {
                regs[r1] = 0;
                reg_valid[r1] = true;
                ip += 2;
                continue;
            }
        }
        // `mov [rcx + disp32], r32` (89 81+ ... for immediate-loaded counts if any)
        if b0 == 0x89 && ip + 6 <= code.len() {
            let modrm = code[ip + 1];
            if (modrm >> 6) == 2 && (modrm & 7) == 1 {
                let reg = ((modrm >> 3) & 7) as usize;
                let disp = u32::from_le_bytes(code[ip + 2..ip + 6].try_into().unwrap());
                if reg_valid[reg] {
                    record_count(&mut map, disp, regs[reg]);
                }
                ip += 6;
                continue;
            }
        }
        // Unrecognized instruction ends the straight-line initializer.
        break;
    }
    map
}

fn find_change_constants(pe: &PeFile) -> Option<((f32, f32), (f32, f32))> {
    // Match the preset 12 / 13 branch that writes two IEEE f32 immediates
    // `(change_scale, change_gain)` to consecutive fields of the enc0 struct:
    //   83 f8 0c              cmp eax, 0xc
    //   75 16                 jne +22
    //   c7 83 <d32> <f32>     mov dword ptr [rbx+d], cs_l
    //   c7 83 <d32+4> <f32>   mov dword ptr [rbx+d+4], cg_l
    //   eb 19                 jmp +25
    //   83 f8 0d              cmp eax, 0xd
    //   75 14                 jne +20
    //   c7 83 <d32> <f32>     mov dword ptr [rbx+d], cs_m
    //   c7 83 <d32+4> <f32>   mov dword ptr [rbx+d+4], cg_m
    for &sec in &pe.sections {
        if (sec.characteristics & IMAGE_SCN_MEM_EXECUTE) == 0 {
            continue;
        }
        let code = pe.section_raw(sec);
        if code.len() < 52 {
            continue;
        }
        for i in 0..=code.len() - 52 {
            if code[i] == 0x83
                && code[i + 1] == 0xf8
                && code[i + 2] == 0x0c
                && code[i + 3] == 0x75
                && code[i + 5] == 0xc7
                && (code[i + 6] & 0xf8) == 0x80
                && code[i + 15] == 0xc7
                && code[i + 16] == code[i + 6]
                && code[i + 25] == 0xeb
                && code[i + 27] == 0x83
                && code[i + 28] == 0xf8
                && code[i + 29] == 0x0d
                && code[i + 30] == 0x75
                && code[i + 32] == 0xc7
                && code[i + 33] == code[i + 6]
                && code[i + 42] == 0xc7
                && code[i + 43] == code[i + 6]
            {
                let d0 = u32::from_le_bytes(code[i + 7..i + 11].try_into().unwrap());
                let d1 = u32::from_le_bytes(code[i + 17..i + 21].try_into().unwrap());
                let d2 = u32::from_le_bytes(code[i + 34..i + 38].try_into().unwrap());
                let d3 = u32::from_le_bytes(code[i + 44..i + 48].try_into().unwrap());
                if d1 == d0 + 4 && d2 == d0 && d3 == d1 {
                    let cs_l = f32::from_le_bytes(code[i + 11..i + 15].try_into().unwrap());
                    let cg_l = f32::from_le_bytes(code[i + 21..i + 25].try_into().unwrap());
                    let cs_m = f32::from_le_bytes(code[i + 38..i + 42].try_into().unwrap());
                    let cg_m = f32::from_le_bytes(code[i + 48..i + 52].try_into().unwrap());
                    if [cs_l, cg_l, cs_m, cg_m].iter().all(|v| v.is_finite() && *v > 0.0 && *v < 100.0)
                    {
                        return Some(((cs_l, cg_l), (cs_m, cg_m)));
                    }
                }
            }
        }
    }
    None
}

fn find_dither_rva(pe: &PeFile, init_fn_rva: u32) -> Result<u32, String> {
    // Locate the caller of `init_fn_rva` in an executable section, then find
    // the read-only data RVA loaded repeatedly (>= 4 times) as the shared
    // 4096-byte dither table across the subsequent stage initializers.
    let is_rdata = |rva: u32| -> bool {
        pe.find_section(rva).is_some_and(|s| {
            let f = s.characteristics;
            (f & IMAGE_SCN_MEM_READ) != 0
                && (f & IMAGE_SCN_MEM_WRITE) == 0
                && (f & IMAGE_SCN_MEM_EXECUTE) == 0
                && pe.read_bytes(rva, 4096).is_ok()
        })
    };
    let mut best: Option<(u32, usize)> = None;
    for &sec in &pe.sections {
        if (sec.characteristics & IMAGE_SCN_MEM_EXECUTE) == 0 {
            continue;
        }
        let code = pe.section_raw(sec);
        if code.len() < 16 {
            continue;
        }
        for i in 0..=code.len() - 5 {
            if code[i] != 0xe8 {
                continue;
            }
            let rel = i32::from_le_bytes(code[i + 1..i + 5].try_into().unwrap()) as i64;
            let target = sec.rva as i64 + (i + 5) as i64 + rel;
            if target != init_fn_rva as i64 {
                continue;
            }
            let win_start = i + 5;
            let win_end = (win_start + 0x500).min(code.len());
            let mut counts: HashMap<u32, usize> = HashMap::new();
            let mut j = win_start;
            while j + 7 <= win_end {
                let b0 = code[j];
                if (b0 == 0x48 || b0 == 0x4c) && code[j + 1] == 0x8d && (code[j + 2] & 0xc7) == 0x05 {
                    let disp = i32::from_le_bytes(code[j + 3..j + 7].try_into().unwrap()) as i64;
                    let rva = (sec.rva as i64 + (j + 7) as i64 + disp) as u32;
                    if is_rdata(rva) {
                        *counts.entry(rva).or_insert(0) += 1;
                    }
                    j += 7;
                    continue;
                }
                j += 1;
            }
            for (rva, cnt) in counts {
                if cnt >= 4 && best.is_none_or(|(_, bc)| cnt > bc) {
                    best = Some((rva, cnt));
                }
            }
        }
    }
    best.map(|(rva, _)| rva)
        .ok_or_else(|| "dlss45: could not locate rrlite 4 KiB dither table in DLL".into())
}

fn scan_dll(pe: &PeFile) -> Result<ScannedDll, String> {
    for &sec in &pe.sections {
        if (sec.characteristics & IMAGE_SCN_MEM_EXECUTE) == 0 {
            continue;
        }
        let code = pe.section_raw(sec);
        if code.len() < 16 {
            continue;
        }
        // Look for `cmp edx, 0xc; jne rel32` followed at the branch target by
        // `cmp edx, 0xd; jne rel32`.
        for i in 0..=code.len() - 9 {
            if code[i] != 0x83 || code[i + 1] != 0xfa || code[i + 2] != 0x0c {
                continue;
            }
            if code[i + 3] != 0x0f || code[i + 4] != 0x85 {
                continue;
            }
            let rel_m = i32::from_le_bytes(code[i + 5..i + 9].try_into().unwrap()) as isize;
            let m_cmp = (i as isize + 9).wrapping_add(rel_m);
            if m_cmp < 0 || (m_cmp as usize) + 9 > code.len() {
                continue;
            }
            let mc = m_cmp as usize;
            if code[mc] != 0x83
                || code[mc + 1] != 0xfa
                || code[mc + 2] != 0x0d
                || code[mc + 3] != 0x0f
                || code[mc + 4] != 0x85
            {
                continue;
            }
            let l_entries = decode_desc_branch(code, sec.rva, i + 9);
            let m_entries = decode_desc_branch(code, sec.rva, mc + 9);
            if l_entries.len() < 100 || m_entries.len() < 100 {
                continue;
            }
            // Walk back up to 8 bytes for `sub rsp, imm8` prologue.
            let mut fn_off = i;
            if i >= 4 && code[i - 4] == 0x48 && code[i - 3] == 0x83 && code[i - 2] == 0xec {
                fn_off = i - 4;
            }
            let init_fn_rva = sec.rva + fn_off as u32;
            let dither_rva = find_dither_rva(pe, init_fn_rva)?;
            let (l_change, m_change) = find_change_constants(pe).ok_or_else(|| {
                "dlss45: could not locate rrlite motion-change constants in DLL".to_string()
            })?;
            return Ok(ScannedDll {
                init_fn_rva,
                dither_rva,
                l_entries,
                m_entries,
                l_change,
                m_change,
            });
        }
    }
    Err(
        "dlss45: DLL does not contain DLSS 4.5 rrlite preset M/L descriptor tables \
         (supply NVIDIA's nvngx_dlss.dll 310.7+ / 310.9.16)"
            .into(),
    )
}

#[inline]
fn gp(n: usize) -> usize {
    32 * (n / 32) + 2 * ((n % 32) / 4) + (n % 2) + 16 * ((n % 4) / 2)
}

fn pgp(n: usize) -> Vec<usize> {
    (0..n).map(gp).collect()
}

fn align_u8(v: &mut Vec<u8>) -> u32 {
    let rem = v.len() & 255;
    if rem != 0 {
        v.resize(v.len() + (256 - rem), 0);
    }
    v.len() as u32
}

fn align_u16(v: &mut Vec<u16>) -> u32 {
    // 256 bytes = 128 u16 elements.
    let rem = v.len() & 127;
    if rem != 0 {
        v.resize(v.len() + (128 - rem), 0);
    }
    v.len() as u32
}

/// Convert an `f16` bit pattern to OCP E4M3FN and verify it lies exactly on
/// the finite E4M3FN grid (no NaN, no Inf, no rounding loss).
#[inline]
fn strict_f16_to_e4m3(bits: u16) -> Result<u8, u16> {
    let exp = (bits >> 10) & 0x1f;
    if exp == 0x1f {
        return Err(bits);
    }
    let code = e4m3_from_f16_bits(bits);
    if (code & 0x7f) == 0x7f {
        return Err(bits);
    }
    let back = f16_to_f32(bits);
    let rt = e4m3_to_f32_zero_nan(code);
    if back != rt {
        return Err(bits);
    }
    Ok(code)
}

fn check_finite_f16(raw: &[u16], label: &str) -> Result<(), String> {
    if let Some((i, &bits)) = raw.iter().enumerate().find(|(_, &b)| (b & 0x7c00) == 0x7c00) {
        return Err(format!("dlss45: non-finite f16 {bits:#06x} at {label}[{i}]"));
    }
    Ok(())
}

fn read_field(
    pe: &PeFile,
    entries: &HashMap<(u8, u8), DescEntry>,
    preset: Preset,
    stage: u8,
    field: u8,
    expected: usize,
) -> Result<Vec<u16>, String> {
    let Some(e) = entries.get(&(stage, field)) else {
        return Err(format!(
            "dlss45: missing descriptor preset={} stage={stage} field={field}",
            preset.as_str()
        ));
    };
    let (Some(count), Some(rva)) = (e.count, e.rva) else {
        return Err(format!(
            "dlss45: incomplete descriptor preset={} stage={stage} field={field}",
            preset.as_str()
        ));
    };
    if count as usize != expected {
        return Err(format!(
            "dlss45: preset={} stage={stage} field={field} count={count} (expected {expected})",
            preset.as_str()
        ));
    }
    pe.read_u16s(rva, expected)
}

fn read_e4_field(
    pe: &PeFile,
    entries: &HashMap<(u8, u8), DescEntry>,
    preset: Preset,
    stage: u8,
    field: u8,
    expected: usize,
) -> Result<Vec<u8>, String> {
    let raw = read_field(pe, entries, preset, stage, field, expected)?;
    let mut out = Vec::with_capacity(expected);
    for (i, &bits) in raw.iter().enumerate() {
        match strict_f16_to_e4m3(bits) {
            Ok(code) => out.push(code),
            Err(bad) => {
                return Err(format!(
                    "dlss45: preset={} stage={stage} field={field}[{i}]={bad:#06x} is not a finite E4M3FN value",
                    preset.as_str()
                ));
            }
        }
    }
    Ok(out)
}

fn push_vec_pg(w16: &mut Vec<u16>, raw: &[u16], n: usize, scale: f32) -> u32 {
    let off = align_u16(w16);
    let g = pgp(n);
    for k in 0..n {
        w16.push(f16_bits(f16_to_f32(raw[g[k]]) * scale));
    }
    off
}

#[allow(clippy::too_many_arguments)]
fn append_layer(
    w8: &mut Vec<u8>,
    w16: &mut Vec<u16>,
    pe: &PeFile,
    entries: &HashMap<(u8, u8), DescEntry>,
    preset: Preset,
    stage: u8,
    c: usize,
    heads: usize,
    npm: usize,
    cin: usize,
    nc: usize,
) -> Result<GpuLayer, String> {
    let gc = pgp(c);
    let g4c = pgp(4 * c);
    let f4 = read_field(pe, entries, preset, stage, 4, c)?;
    let f5 = read_e4_field(pe, entries, preset, stage, 5, 2 * heads * 32 * c)?;
    let f6 = read_e4_field(pe, entries, preset, stage, 6, c * 32 * heads)?;
    let f7 = read_field(pe, entries, preset, stage, 7, c)?;
    let f8 = read_field(pe, entries, preset, stage, 8, heads * 256)?;
    let f9 = read_field(pe, entries, preset, stage, 9, c)?;
    let f10 = read_e4_field(pe, entries, preset, stage, 10, nc * 32 * c)?;
    let f11 = read_field(pe, entries, preset, stage, 11, nc * 32)?;
    let f12 = read_e4_field(pe, entries, preset, stage, 12, nc * 32 * c)?;
    let f13 = read_field(pe, entries, preset, stage, 13, c)?;
    for (fld, raw) in [(4, &f4), (7, &f7), (8, &f8), (9, &f9), (11, &f11), (13, &f13)] {
        check_finite_f16(raw, &format!("{}:s{stage}.f{fld}", preset.as_str()))?;
    }

    let mut d = GpuLayer {
        c: c as u32,
        heads: heads as u32,
        nc: nc as u32,
        npm: npm as u32,
        cin: cin as u32,
        ..Default::default()
    };

    let sqrt_c = (c as f32).sqrt();
    d.g1 = push_vec_pg(w16, &f4, c, sqrt_c);
    d.bo = push_vec_pg(w16, &f7, c, 1.0);
    d.g2 = push_vec_pg(w16, &f9, c, sqrt_c);
    d.b2 = push_vec_pg(w16, &f13, c, 1.0);

    // Q: [heads][32][C]
    d.q = align_u8(w8);
    for h in 0..heads {
        for j in 0..32 {
            let base = (h * 32 + j) * c;
            for k in 0..c {
                w8.push(f5[base + gc[k]]);
            }
        }
    }
    // V: [heads][32][C]
    d.v = align_u8(w8);
    for h in 0..heads {
        for j in 0..32 {
            let base = ((heads + h) * 32 + j) * c;
            for k in 0..c {
                w8.push(f5[base + gc[k]]);
            }
        }
    }
    // Relative position bias: [heads][16][16] * 2*sqrt(2)
    let bias_scale = 2.0f32 * std::f32::consts::SQRT_2;
    d.attn_bias = align_u16(w16);
    for &v in &f8 {
        w16.push(f16_bits(f16_to_f32(v) * bias_scale));
    }
    // Wo: [heads][C][32] so each head's [64, 32] @ [C, 32]^T is contiguous.
    d.wo = align_u8(w8);
    for h in 0..heads {
        for n in 0..c {
            let base = gc[n] * 32 * heads + h * 32;
            w8.extend_from_slice(&f6[base..base + 32]);
        }
    }
    // W1: [NC * 32][C]
    d.w1 = align_u8(w8);
    for ch in 0..nc {
        for j in 0..32 {
            let base = (ch * 32 + j) * c;
            for k in 0..c {
                w8.push(f10[base + gc[k]]);
            }
        }
    }
    d.b1 = align_u16(w16);
    w16.extend_from_slice(&f11);
    // W2: [C][NC * 32] contiguous along K across all MLP chunks.
    d.w2 = align_u8(w8);
    for n in 0..c {
        let base = gc[n] * (nc * 32);
        w8.extend_from_slice(&f12[base..base + nc * 32]);
    }

    if npm > 0 {
        let f14 = read_e4_field(pe, entries, preset, stage, 14, 4 * c * npm)?;
        let f15 = read_field(pe, entries, preset, stage, 15, npm)?;
        check_finite_f16(&f15, &format!("{}:s{stage}.f15", preset.as_str()))?;
        let gnp = pgp(npm);
        d.merge_w = align_u8(w8);
        for n in 0..npm {
            let base = gnp[n] * 4 * c;
            for k in 0..4 * c {
                w8.push(f14[base + g4c[k]]);
            }
        }
        d.merge_b = align_u16(w16);
        for n in 0..npm {
            w16.push(f15[gnp[n]]);
        }
    }
    if cin > 0 {
        let f16_e4 = read_e4_field(pe, entries, preset, stage, 16, 4 * c * cin)?;
        let f17 = read_field(pe, entries, preset, stage, 17, 4 * c)?;
        check_finite_f16(&f17, &format!("{}:s{stage}.f17", preset.as_str()))?;
        let gcin = pgp(cin);
        d.expand_w = align_u8(w8);
        for n in 0..4 * c {
            let base = g4c[n] * cin;
            for k in 0..cin {
                w8.push(f16_e4[base + gcin[k]]);
            }
        }
        d.expand_b = align_u16(w16);
        for q in 0..4 {
            for ch in 0..c {
                w16.push(f17[q * c + gc[ch]]);
            }
        }
    }
    Ok(d)
}

fn build_preset(pe: &PeFile, scan: &ScannedDll, preset: Preset) -> Result<Dlss45Weights, String> {
    let entries = match preset {
        Preset::M => &scan.m_entries,
        Preset::L => &scan.l_entries,
    };
    let (change_scale, change_gain) = match preset {
        Preset::M => scan.m_change,
        Preset::L => scan.l_change,
    };

    // Stage 10 scalar log-parameters: f18 -> sigma (clamped <= 8), f19 -> rho, f20 -> post_gain.
    let s18 = read_field(pe, entries, preset, 10, 18, 1)?;
    let s19 = read_field(pe, entries, preset, 10, 19, 1)?;
    let s20 = read_field(pe, entries, preset, 10, 20, 1)?;
    check_finite_f16(&s18, "s10.f18")?;
    check_finite_f16(&s19, "s10.f19")?;
    check_finite_f16(&s20, "s10.f20")?;
    let constants = ModelConstants {
        change_scale,
        change_gain,
        dec0_sigma: f16_to_f32(s18[0]).exp().min(8.0),
        dec0_rho: f16_to_f32(s19[0]).exp(),
        post_gain: f16_to_f32(s20[0]).exp(),
    };
    if ![
        constants.dec0_sigma,
        constants.dec0_rho,
        constants.post_gain,
    ]
    .iter()
    .all(|v| v.is_finite() && *v > 0.0 && *v <= 64.0)
    {
        return Err(format!("dlss45: implausible extracted scalars for preset {}: {constants:?}", preset.as_str()));
    }

    let mut w8 = Vec::with_capacity(2 * 1024 * 1024);
    let mut w16 = Vec::with_capacity(32 * 1024);
    let mut layers = [GpuLayer::default(); 12];
    let specs: [(u8, usize, usize, usize, usize); 10] = [
        (1, 64, 2, 96, 0),
        (2, 96, 4, 128, 0),
        (11, 128, 4, 0, 0),
        (12, 128, 4, 0, 0),
        (13, 128, 4, 0, 0),
        (14, 128, 4, 0, 0),
        (15, 128, 4, 0, 0),
        (16, 128, 4, 0, 0),
        (8, 96, 4, 0, 128),
        (9, 64, 2, 0, 96),
    ];
    for (i, &(stage, c, heads, npm, cin)) in specs.iter().enumerate() {
        layers[i] = append_layer(&mut w8, &mut w16, pe, entries, preset, stage, c, heads, npm, cin, c / 8)?;
    }

    let (mut enc0_w, mut enc0_b, mut dec0_w, mut dec0_b) = (0, 0, 0, 0);
    let (mut emb_w1, mut emb_b1, mut emb_w2, mut emb_b2) = (0, 0, 0, 0);

    if preset == Preset::M {
        let g64 = pgp(64);
        let f14 = read_e4_field(pe, entries, Preset::M, 0, 14, 5120)?;
        let f15 = read_field(pe, entries, Preset::M, 0, 15, 64)?;
        check_finite_f16(&f15, "M:s0.f15")?;
        // [64][96]: 80 active feature-rank columns + 16 zero padding for 32-byte alignment.
        enc0_w = align_u8(&mut w8);
        for n in 0..64 {
            let base = g64[n] * 80;
            w8.extend_from_slice(&f14[base..base + 80]);
            w8.extend_from_slice(&[0u8; 16]);
        }
        enc0_b = align_u16(&mut w16);
        for n in 0..64 {
            w16.push(f15[g64[n]]);
        }

        let f16_e4 = read_e4_field(pe, entries, Preset::M, 10, 16, 8192)?;
        let f17 = read_field(pe, entries, Preset::M, 10, 17, 128)?;
        check_finite_f16(&f17, "M:s10.f17")?;
        // [96][64]: 4 x 20 used columns (j=0..16, padded to 20 per sub-position) + 16 zero rows.
        dec0_w = align_u8(&mut w8);
        for q in 0..4 {
            for j in 0..20 {
                let base = (q * 32 + j) * 64;
                for k in 0..64 {
                    w8.push(f16_e4[base + g64[k]]);
                }
            }
        }
        w8.resize(w8.len() + 16 * 64, 0);
        dec0_b = align_u16(&mut w16);
        for q in 0..4 {
            for j in 0..20 {
                w16.push(f17[q * 32 + j]);
            }
        }
        w16.resize(w16.len() + 16, 0);
    } else {
        layers[10] = append_layer(&mut w8, &mut w16, pe, entries, Preset::L, 0, 32, 2, 64, 0, 4)?;
        layers[11] = append_layer(&mut w8, &mut w16, pe, entries, Preset::L, 10, 32, 2, 0, 64, 4)?;
        let g32 = pgp(32);
        let f0 = read_e4_field(pe, entries, Preset::L, 0, 0, 640)?;
        let f1 = read_field(pe, entries, Preset::L, 0, 1, 32)?;
        let f2 = read_e4_field(pe, entries, Preset::L, 0, 2, 1024)?;
        let f3 = read_field(pe, entries, Preset::L, 0, 3, 32)?;
        check_finite_f16(&f1, "L:s0.f1")?;
        check_finite_f16(&f3, "L:s0.f3")?;
        // [32][32]: 20 active columns + 12 zero padding.
        emb_w1 = align_u8(&mut w8);
        for n in 0..32 {
            let base = n * 20;
            w8.extend_from_slice(&f0[base..base + 20]);
            w8.extend_from_slice(&[0u8; 12]);
        }
        emb_b1 = align_u16(&mut w16);
        w16.extend_from_slice(&f1);
        emb_w2 = align_u8(&mut w8);
        for n in 0..32 {
            let base = g32[n] * 32;
            w8.extend_from_slice(&f2[base..base + 32]);
        }
        emb_b2 = align_u16(&mut w16);
        for n in 0..32 {
            w16.push(f3[g32[n]]);
        }
    }

    let dither_bytes = pe.read_bytes(scan.dither_rva, 4096)?;
    let dither = align_u16(&mut w16);
    for chunk in dither_bytes.chunks_exact(2) {
        w16.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    align_u8(&mut w8);
    align_u16(&mut w16);

    Ok(Dlss45Weights {
        preset,
        dll_sha256: pe.sha256.clone(),
        constants,
        w8,
        w16,
        layers,
        enc0_w,
        enc0_b,
        dec0_w,
        dec0_b,
        emb_w1,
        emb_b1,
        emb_w2,
        emb_b2,
        dither,
    })
}

/// Extract and validate one preset (`M` or `L`) from `nvngx_dlss.dll`.
pub fn load_dll(path: &Path, preset: Preset) -> Result<Dlss45Weights, String> {
    let pe = PeFile::load(path)?;
    let scan = scan_dll(&pe)?;
    build_preset(&pe, &scan, preset)
}

/// Extract and validate both presets from a single read of `nvngx_dlss.dll`.
pub fn load_dll_both(path: &Path) -> Result<(Dlss45Weights, Dlss45Weights), String> {
    let pe = PeFile::load(path)?;
    let scan = scan_dll(&pe)?;
    let m = build_preset(&pe, &scan, Preset::M)?;
    let l = build_preset(&pe, &scan, Preset::L)?;
    Ok((m, l))
}

/// Validate a DLL and summarize extracted metadata, constants, and digests.
pub fn inspect_dll(path: &Path) -> Result<DllInspection, String> {
    let pe = PeFile::load(path)?;
    let scan = scan_dll(&pe)?;
    let dither = pe.read_bytes(scan.dither_rva, 4096)?;
    let m = build_preset(&pe, &scan, Preset::M)?;
    let l = build_preset(&pe, &scan, Preset::L)?;
    Ok(DllInspection {
        is_known_310_9_16: pe.sha256 == KNOWN_310_9_16_SHA256,
        sha256: pe.sha256,
        file_bytes: pe.bytes.len(),
        init_fn_rva: scan.init_fn_rva,
        dither_rva: scan.dither_rva,
        dither_sha256: sha256_hex(&dither),
        m_constants: m.constants,
        l_constants: l.constants,
        m_w8_bytes: m.w8.len(),
        m_w16_bytes: m.w16.len() * 2,
        m_w8_sha256: m.w8_sha256(),
        m_w16_sha256: m.w16_sha256(),
        l_w8_bytes: l.w8.len(),
        l_w16_bytes: l.w16.len() * 2,
        l_w8_sha256: l.w8_sha256(),
        l_w16_sha256: l.w16_sha256(),
    })
}

/// Build a tiny deterministic synthetic weight set (no NVIDIA DLL needed) for
/// unit tests verifying GPU pipeline execution, parity, and fallback wiring.
#[cfg(test)]
pub(crate) fn synthetic_weights(preset: Preset, seed: u64) -> Dlss45Weights {
    let mut rng = seed ^ 0x9e37_79b9_7f4a_7c15;
    let mut next_u32 = || -> u32 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng & 0xffff_ffff) as u32
    };
    let mut next_e4 = || -> u8 {
        // Small values in [-0.25, 0.25] so chained layers never overflow f16.
        let r = (next_u32() % 25) as i32 - 12;
        e4m3_from_f16_bits(f16_bits(r as f32 * 0.015625))
    };
    let mut w8 = Vec::new();
    let mut w16 = Vec::new();
    let mut layers = [GpuLayer::default(); 12];
    let specs: [(usize, usize, usize, usize, usize); 10] = [
        (64, 2, 96, 0, 8),
        (96, 4, 128, 0, 12),
        (128, 4, 0, 0, 16),
        (128, 4, 0, 0, 16),
        (128, 4, 0, 0, 16),
        (128, 4, 0, 0, 16),
        (128, 4, 0, 0, 16),
        (128, 4, 0, 0, 16),
        (96, 4, 0, 128, 12),
        (64, 2, 0, 96, 8),
    ];
    let mut fill_layer = |w8: &mut Vec<u8>, w16: &mut Vec<u16>, c, heads, npm, cin, nc| {
        let mut d = GpuLayer {
            c: c as u32,
            heads: heads as u32,
            nc: nc as u32,
            npm: npm as u32,
            cin: cin as u32,
            ..Default::default()
        };
        let mut push_e4 = |w8: &mut Vec<u8>, n: usize| {
            let o = align_u8(w8);
            for _ in 0..n {
                w8.push(next_e4());
            }
            o
        };
        let push_h = |w16: &mut Vec<u16>, n: usize, val: f32| {
            let o = align_u16(w16);
            for i in 0..n {
                let jitter = ((i % 5) as f32 - 2.0) * 0.01;
                w16.push(f16_bits(val + jitter));
            }
            o
        };
        d.q = push_e4(w8, heads * 32 * c);
        d.v = push_e4(w8, heads * 32 * c);
        d.wo = push_e4(w8, heads * c * 32);
        d.w1 = push_e4(w8, nc * 32 * c);
        d.w2 = push_e4(w8, c * nc * 32);
        d.g1 = push_h(w16, c, 1.0);
        d.bo = push_h(w16, c, 0.0);
        d.g2 = push_h(w16, c, 1.0);
        d.b2 = push_h(w16, c, 0.0);
        d.attn_bias = push_h(w16, heads * 256, 0.0);
        d.b1 = push_h(w16, nc * 32, 0.0);
        if npm > 0 {
            d.merge_w = push_e4(w8, npm * 4 * c);
            d.merge_b = push_h(w16, npm, 0.0);
        }
        if cin > 0 {
            d.expand_w = push_e4(w8, 4 * c * cin);
            d.expand_b = push_h(w16, 4 * c, 0.0);
        }
        d
    };
    for (i, &(c, h, npm, cin, nc)) in specs.iter().enumerate() {
        layers[i] = fill_layer(&mut w8, &mut w16, c, h, npm, cin, nc);
    }
    let (mut enc0_w, mut enc0_b, mut dec0_w, mut dec0_b) = (0, 0, 0, 0);
    let (mut emb_w1, mut emb_b1, mut emb_w2, mut emb_b2) = (0, 0, 0, 0);
    if preset == Preset::M {
        enc0_w = align_u8(&mut w8);
        for _ in 0..64 * 96 {
            w8.push(next_e4());
        }
        enc0_b = align_u16(&mut w16);
        w16.resize(w16.len() + 64, 0);
        dec0_w = align_u8(&mut w8);
        for _ in 0..96 * 64 {
            w8.push(next_e4());
        }
        dec0_b = align_u16(&mut w16);
        w16.resize(w16.len() + 96, 0);
    } else {
        layers[10] = fill_layer(&mut w8, &mut w16, 32, 2, 64, 0, 4);
        layers[11] = fill_layer(&mut w8, &mut w16, 32, 2, 0, 64, 4);
        emb_w1 = align_u8(&mut w8);
        for _ in 0..32 * 32 {
            w8.push(next_e4());
        }
        emb_b1 = align_u16(&mut w16);
        w16.resize(w16.len() + 32, 0);
        emb_w2 = align_u8(&mut w8);
        for _ in 0..32 * 32 {
            w8.push(next_e4());
        }
        emb_b2 = align_u16(&mut w16);
        w16.resize(w16.len() + 32, 0);
    }
    let dither = align_u16(&mut w16);
    for i in 0..2048u32 {
        w16.push(((i.wrapping_mul(2654435761)) >> 16) as u16);
    }
    align_u8(&mut w8);
    align_u16(&mut w16);
    Dlss45Weights {
        preset,
        dll_sha256: "synthetic".into(),
        constants: ModelConstants {
            change_scale: 9.0,
            change_gain: 0.2,
            dec0_sigma: 2.0,
            dec0_rho: 0.08,
            post_gain: 2.5,
        },
        w8,
        w16,
        layers,
        enc0_w,
        enc0_b,
        dec0_w,
        dec0_b,
        emb_w1,
        emb_b1,
        emb_w2,
        emb_b2,
        dither,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_and_precision_parsing_and_auto_resolution() {
        assert_eq!(Preset::parse("m"), Some(Preset::M));
        assert_eq!(Preset::parse("L"), Some(Preset::L));
        assert_eq!(Preset::parse("12"), Some(Preset::L));
        assert_eq!(Preset::parse("13"), Some(Preset::M));
        assert_eq!(Preset::parse("unknown"), None);

        assert_eq!(PresetMode::parse("auto").resolve(0, 640, 360, 1280, 720), Preset::M);
        assert_eq!(PresetMode::parse("auto").resolve(0, 640, 360, 1920, 1080), Preset::L);
        assert_eq!(PresetMode::parse("auto").resolve(12, 1280, 720, 1920, 1080), Preset::L);
        assert_eq!(PresetMode::parse("auto").resolve(13, 640, 360, 1920, 1080), Preset::M);
        assert_eq!(PresetMode::parse("M").resolve(12, 640, 360, 1920, 1080), Preset::M);

        assert_eq!(Precision::parse("auto"), Some(Precision::Auto));
        assert_eq!(Precision::parse("fast"), Some(Precision::Fast));
        assert_eq!(Precision::parse("fp16"), Some(Precision::Half));
        assert_eq!(Precision::parse("exact"), Some(Precision::Exact));
        assert_eq!(Precision::parse("bogus"), None);
    }

    #[test]
    fn rejects_invalid_or_non_rrlite_pe_bytes() {
        assert!(PeFile::from_bytes(b"not a pe".to_vec(), "bad").is_err());
        let mut fake = vec![0u8; 0x400];
        fake[0..2].copy_from_slice(b"MZ");
        fake[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        fake[0x80..0x84].copy_from_slice(b"PE\0\0");
        fake[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        fake[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        // 1 tiny executable section without rrlite init_fn
        let sec = 0x80 + 24;
        fake[sec + 8..sec + 12].copy_from_slice(&0x100u32.to_le_bytes());
        fake[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        fake[sec + 16..sec + 20].copy_from_slice(&0x100u32.to_le_bytes());
        fake[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());
        fake[sec + 36..sec + 40].copy_from_slice(&IMAGE_SCN_MEM_EXECUTE.to_le_bytes());
        let pe = PeFile::from_bytes(fake, "empty.dll").unwrap();
        assert!(scan_dll(&pe).is_err());
    }

    #[test]
    fn synthetic_weights_are_aligned_and_roundtrip_e4m3() {
        for preset in [Preset::M, Preset::L] {
            let w = synthetic_weights(preset, 42);
            assert_eq!(w.w8.len() % 256, 0);
            assert_eq!(w.w16.len() % 128, 0);
            let wide = w.widen_w8_to_f16();
            assert_eq!(wide.len(), w.w8.len());
            for (&b, &h) in w.w8.iter().zip(wide.iter()) {
                assert_eq!(e4m3_from_f16_bits(h), b);
            }
        }
    }

    #[test]
    fn dynamic_scan_matches_official_310_9_16_dll() {
        let Ok(path) = std::env::var("PORT_DLSS45_DLL") else {
            return;
        };
        let info = inspect_dll(Path::new(&path)).expect("inspect official nvngx_dlss.dll");
        assert_eq!(info.init_fn_rva, 0x0008_9410);
        assert_eq!(info.dither_rva, 0x0013_5290);
        if info.is_known_310_9_16 {
            assert_eq!(
                info.dither_sha256,
                "4707682a85d793cafcfe746e70d181190ba59bd989b88e27dee9edf1f20305b8"
            );
            assert_eq!(info.m_constants.change_scale.to_bits(), 0x4110_b897);
            assert_eq!(info.m_constants.change_gain.to_bits(), 0x3e64_ef22);
            assert_eq!(info.m_constants.dec0_sigma, 8.0);
            assert!((info.m_constants.dec0_rho - 0.078632615).abs() < 1e-6);
            assert!((info.m_constants.post_gain - 2.7530112).abs() < 1e-6);
            assert_eq!(info.l_constants.change_scale.to_bits(), 0x40a4_6810);
            assert_eq!(info.l_constants.change_gain.to_bits(), 0x3da8_7763);
            assert_eq!(info.l_constants.dec0_sigma, 8.0);
            assert!((info.l_constants.dec0_rho - 0.0978598).abs() < 1e-6);
            assert!((info.l_constants.post_gain - 2.9796233).abs() < 1e-6);
            eprintln!(
                "dlss45 310.9.16: M w8={}B ({}) w16={}B ({}) | L w8={}B ({}) w16={}B ({})",
                info.m_w8_bytes,
                info.m_w8_sha256,
                info.m_w16_bytes,
                info.m_w16_sha256,
                info.l_w8_bytes,
                info.l_w8_sha256,
                info.l_w16_bytes,
                info.l_w16_sha256,
            );
        }
    }
}
