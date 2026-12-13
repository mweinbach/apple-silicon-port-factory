//! SM4 and SM5 token streams. Offsets include the profile and size DWORDs,
//! consistent with the debug-info locations used by native_dxbc. Numeric
//! opcodes, register kinds and masks follow the Windows SDK and Microsoft's
//! DirectX-Headers D3D12TokenizedProgramFormat.hpp.
use crate::strings::le_u32;
use std::fmt::Write;

#[rustfmt::skip]
const OPCODES:[&str;235]=[
    "add", "and", "break", "breakc", "call", "callc",
    "case", "continue", "continuec", "cut", "default", "deriv_rtx",
    "deriv_rty", "discard", "div", "dp2", "dp3", "dp4",
    "else", "emit", "emitthencut", "endif", "endloop", "endswitch",
    "eq", "exp", "frc", "ftoi", "ftou", "ge",
    "iadd", "if", "ieq", "ige", "ilt", "imad",
    "imax", "imin", "imul", "ine", "ineg", "ishl",
    "ishr", "itof", "label", "ld", "ld_ms", "log",
    "loop", "lt", "mad", "min", "max", "customdata",
    "mov", "movc", "mul", "ne", "nop", "not",
    "or", "resinfo", "ret", "retc", "round_ne", "round_ni",
    "round_pi", "round_z", "rsq", "sample", "sample_c", "sample_c_lz",
    "sample_l", "sample_d", "sample_b", "sqrt", "switch", "sincos",
    "udiv", "ult", "uge", "umul", "umad", "umax",
    "umin", "ushr", "utof", "xor", "dcl_resource", "dcl_constantbuffer",
    "dcl_sampler", "dcl_index_range", "dcl_gs_output_primitive_topology", "dcl_gs_input_primitive", "dcl_maxOutputVertexCount", "dcl_input",
    "dcl_input_sgv", "dcl_input_siv", "dcl_input_ps", "dcl_input_ps_sgv", "dcl_input_ps_siv", "dcl_output",
    "dcl_output_sgv", "dcl_output_siv", "dcl_temps", "dcl_indexableTemp", "dcl_globalFlags", "reserved0",
    "lod", "gather4", "sample_pos", "sample_info", "reserved1", "hs_decls",
    "hs_control_point_phase", "hs_fork_phase", "hs_join_phase", "emit_stream", "cut_stream", "emitthencut_stream",
    "interface_call", "bufinfo", "deriv_rtx_coarse", "deriv_rtx_fine", "deriv_rty_coarse", "deriv_rty_fine",
    "gather4_c", "gather4_po", "gather4_po_c", "rcp", "f32tof16", "f16tof32",
    "uaddc", "usubb", "countbits", "firstbit_hi", "firstbit_lo", "firstbit_shi",
    "ubfe", "ibfe", "bfi", "bfrev", "swapc", "dcl_stream",
    "dcl_function_body", "dcl_function_table", "dcl_interface", "dcl_input_control_point_count", "dcl_output_control_point_count", "dcl_tess_domain",
    "dcl_tess_partitioning", "dcl_tess_output_primitive", "dcl_hs_max_tessfactor", "dcl_hs_fork_phase_instance_count", "dcl_hs_join_phase_instance_count", "dcl_thread_group",
    "dcl_uav_typed", "dcl_uav_raw", "dcl_uav_structured", "dcl_tgsm_raw", "dcl_tgsm_structured", "dcl_resource_raw",
    "dcl_resource_structured", "ld_uav_typed", "store_uav_typed", "ld_raw", "store_raw", "ld_structured",
    "store_structured", "atomic_and", "atomic_or", "atomic_xor", "atomic_cmp_store", "atomic_iadd",
    "atomic_imax", "atomic_imin", "atomic_umax", "atomic_umin", "imm_atomic_alloc", "imm_atomic_consume",
    "imm_atomic_iadd", "imm_atomic_and", "imm_atomic_or", "imm_atomic_xor", "imm_atomic_exch", "imm_atomic_cmp_exch",
    "imm_atomic_imax", "imm_atomic_imin", "imm_atomic_umax", "imm_atomic_umin", "sync", "dadd",
    "dmax", "dmin", "dmul", "deq", "dge", "dlt",
    "dne", "dmov", "dmovc", "dtof", "ftod", "eval_snapped",
    "eval_sample_index", "eval_centroid", "dcl_gs_instance_count", "abort", "debug_break", "reserved0",
    "ddiv", "dfma", "drcp", "msad", "dtoi", "dtou",
    "itod", "utod", "reserved0", "gather4_feedback", "gather4_c_feedback", "gather4_po_feedback",
    "gather4_po_c_feedback", "ld_feedback", "ld_ms_feedback", "ld_uav_typed_feedback", "ld_raw_feedback", "ld_structured_feedback",
    "sample_l_feedback", "sample_c_lz_feedback", "sample_clamp_feedback", "sample_b_clamp_feedback", "sample_d_clamp_feedback", "sample_c_clamp_feedback",
    "check_access_fully_mapped",
];

#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub offset: usize,
    pub end: usize,
    pub opcode: u32,
    pub index: Option<usize>,
}

pub(super) struct Program {
    pub frames: Vec<Frame>,
    pub executable: Vec<usize>,
    pub stage: usize,
    words: Vec<u32>,
}

impl Program {
    pub fn parse(data: &[u8]) -> Option<Self> {
        let version = le_u32(data, 0)?;
        let stage = (version >> 16) as usize;
        if data.len() < 12
            || le_u32(data, 4)? as usize * 4 != data.len()
            || stage > 5
            || !matches!(version & 0xffff, 0x40 | 0x41 | 0x50 | 0x51)
        {
            return None;
        }
        let words: Vec<_> = data
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let mut frames = Vec::new();
        let mut executable = Vec::new();
        let mut start = 2usize;
        while let Some(&word) = words.get(start) {
            let opcode = word & 0x7ff;
            if matches!(opcode, 107 | 112 | 209 | 218 | 235..) || frames.len() >= 1 << 20 {
                return None;
            }
            let long = opcode == 53 || (word >> 31 != 0 && matches!(opcode, 120 | 144..=146 | 155));
            let size = if long {
                *words.get(start + 1)?
            } else {
                (word >> 24) & 127
            } as usize;
            if size < 1 + usize::from(long) || size > words.len() - start {
                return None;
            }
            let end = start + size;
            let index = if matches!(opcode,44|53|88..=106|113..=116|143..=162|206) {
                None
            } else {
                let n = executable.len();
                executable.push(frames.len());
                Some(n)
            };
            let frame = Frame {
                offset: start * 4,
                end: end * 4,
                opcode,
                index,
            };
            // Decode every operation, including those outside a requested
            // slice, so malformed lengths do not publish a partial result.
            let mut instruction = Instruction::new(&words[start..end], opcode, 0)?;
            instruction.validate()?;
            frames.push(frame);
            start = end;
        }
        Some(Self {
            frames,
            executable,
            stage,
            words,
        })
    }
    pub fn end(&self) -> usize {
        self.words.len() * 4
    }
    pub fn profile(&self) -> String {
        let version = self.words[0];
        format!(
            "{}_{}_{}",
            ["ps", "vs", "gs", "hs", "ds", "cs"][self.stage],
            (version >> 4) & 15,
            version & 15
        )
    }
    pub fn disassemble(&self, frame: &Frame, flags: u32) -> Option<String> {
        let words = &self.words[frame.offset / 4..frame.end / 4];
        Instruction::new(words, frame.opcode, flags)?.text()
    }
}

fn operand_count(op: u32) -> usize {
    match op {
        2
        | 7
        | 9
        | 10
        | 18..=23
        | 48
        | 53
        | 58
        | 62
        | 92..=94
        | 104..=106
        | 113..=116
        | 144..=155
        | 190
        | 206..=208 => 0,
        3
        | 4
        | 6
        | 8
        | 13
        | 31
        | 44
        | 63
        | 76
        | 88..=91
        | 95..=103
        | 117..=120
        | 143
        | 156..=162 => 1,
        5
        | 11
        | 12
        | 25..=28
        | 40
        | 43
        | 47
        | 54
        | 59
        | 64..=68
        | 75
        | 86
        | 111
        | 121..=125
        | 129..=131
        | 134..=137
        | 141
        | 178
        | 179
        | 199
        | 201
        | 202
        | 205
        | 212
        | 214..=217
        | 234 => 2,
        35
        | 38
        | 46
        | 50
        | 55
        | 69
        | 78
        | 81
        | 82
        | 108
        | 109
        | 132
        | 133
        | 138
        | 139
        | 167
        | 168
        | 172
        | 180..=184
        | 186..=189
        | 200
        | 211
        | 213
        | 223
        | 225
        | 226 => 4,
        70..=72 | 74 | 126 | 127 | 140 | 142 | 185 | 219 | 224 | 227 => 5,
        73 | 128 | 220 | 221 | 228..=230 => 6,
        222 | 231 | 233 => 7,
        232 => 8,
        _ => 3,
    }
}

struct Instruction<'a> {
    opcode: u32,
    flags: u32,
    words: &'a [u32],
    cursor: usize,
}
impl<'a> Instruction<'a> {
    fn new(words: &'a [u32], opcode: u32, flags: u32) -> Option<Self> {
        let mut cursor = 1;
        let mut head = words[0];
        if opcode == 53 || (head >> 31 != 0 && matches!(opcode, 120 | 144..=146 | 155)) {
            cursor = 2;
        } else {
            while head >> 31 != 0 {
                head = *words.get(cursor)?;
                cursor += 1;
            }
        }
        if opcode == 120 {
            cursor += 1;
        }
        (cursor <= words.len()).then_some(Self {
            opcode,
            flags,
            words,
            cursor,
        })
    }
    fn next(&mut self) -> Option<u32> {
        let value = *self.words.get(self.cursor)?;
        self.cursor += 1;
        Some(value)
    }
    fn validate(&mut self) -> Option<()> {
        for _ in 0..operand_count(self.opcode) {
            self.operand(0, false)?;
        }
        let trailing = self.words.len() - self.cursor;
        let valid = match self.opcode {
            53 | 145 | 146 => true,
            88 | 91 | 156 | 158 | 162 => (1..=2).contains(&trailing),
            89 | 90 | 157 | 161 => trailing <= 1,
            94 | 96 | 97 | 99 | 100 | 102..=104 | 144 | 152..=154 | 159 | 206 => trailing == 1,
            160 => trailing == 2,
            105 | 155 => trailing == 3,
            _ => trailing == 0,
        };
        valid.then_some(())
    }
    fn operand(&mut self, depth: u8, emit: bool) -> Option<String> {
        if depth > 8 {
            return None;
        }
        let token = self.next()?;
        let dimensions = (token >> 20) & 3;
        let register = (token >> 12) & 255;
        let mut extension = token;
        let mut modifier = 0;
        let mut precision = 0;
        while extension >> 31 != 0 {
            extension = self.next()?;
            match extension & 63 {
                0 => (),
                1 => {
                    modifier = (extension >> 6) & 255;
                    precision = (extension >> 14) & 7;
                }
                _ => return None,
            }
        }
        let mut out = String::new();
        if register == 4 || register == 5 {
            let count = match token & 3 {
                1 => 1,
                2 => 4,
                _ => return None,
            };
            if dimensions != 0 {
                return None;
            }
            let double = register == 5;
            if emit {
                out.push_str(if double { "d(" } else { "l(" });
            }
            for i in 0..count {
                let value = self.next()?;
                let high = if double { self.next()? } else { 0 };
                if !emit {
                    continue;
                }
                if i != 0 {
                    out.push_str(", ");
                }
                if double {
                    let bits = value as u64 | ((high as u64) << 32);
                    if self.flags & 128 != 0 || !f64::from_bits(bits).is_finite() {
                        write!(out, "0x{bits:016x}").ok()?;
                    } else {
                        write!(out, "{:?}", f64::from_bits(bits)).ok()?;
                    }
                } else if self.flags & 128 != 0 || !f32::from_bits(value).is_finite() {
                    write!(out, "0x{value:08x}").ok()?;
                } else if matches!(self.opcode,1|3|5|6|8|13|30..=43|59|60|63|76|78..=87|132..=142) {
                    write!(out, "{}", value as i32).ok()?;
                } else {
                    write!(out, "{:?}", f32::from_bits(value)).ok()?;
                }
            }
            if emit {
                out.push(')');
            }
        } else {
            const REGISTERS: [&str; 43] = [
                "r",
                "v",
                "o",
                "x",
                "",
                "",
                "s",
                "t",
                "cb",
                "icb",
                "l",
                "vPrim",
                "oDepth",
                "null",
                "rasterizer",
                "oMask",
                "m",
                "fb",
                "ft",
                "fp",
                "fi",
                "fo",
                "vOutputControlPointID",
                "vForkInstanceID",
                "vJoinInstanceID",
                "vicp",
                "vocp",
                "vpc",
                "vDomain",
                "this",
                "u",
                "g",
                "vThreadID",
                "vThreadGroupID",
                "vThreadIDInGroup",
                "vCoverage",
                "vThreadIDInGroupFlattened",
                "vGSInstanceID",
                "oDepthGE",
                "oDepthLE",
                "vCycleCounter",
                "oStencilRef",
                "vInnerCoverage",
            ];
            let prefix = REGISTERS.get(register as usize)?;
            if emit {
                out.push_str(prefix);
            }
            for dimension in 0..dimensions {
                let repr = (token >> (22 + 3 * dimension)) & 7;
                let base = match repr {
                    0 | 3 => Some(self.next()? as u64),
                    1 | 4 => Some(self.next()? as u64 | ((self.next()? as u64) << 32)),
                    2 => None,
                    _ => return None,
                };
                let relative = if repr >= 2 {
                    Some(self.operand(depth + 1, emit)?)
                } else {
                    None
                };
                if emit {
                    let bracket = dimension != 0 || register == 9 || relative.is_some();
                    if bracket {
                        out.push('[');
                    }
                    if let Some(idx) = base {
                        write!(out, "{idx}").ok()?;
                    }
                    if let Some(name) = relative {
                        if base.is_some() {
                            out.push_str(" + ");
                        }
                        out.push_str(&name);
                    }
                    if bracket {
                        out.push(']');
                    }
                }
            }
            if token & 3 == 3 || (token & 3 == 2 && (token >> 2) & 3 == 3) {
                return None;
            }
            if emit && token & 3 == 2 {
                let mode = (token >> 2) & 3;
                let bits = token >> 4;
                if mode != 0 || bits & 15 != 0 {
                    out.push('.');
                    for i in 0..4u32 {
                        if mode == 0 && bits & (1 << i) == 0 {
                            continue;
                        }
                        let lane = if mode == 0 { i } else { (bits >> (i * 2)) & 3 };
                        out.push(b"xyzw"[lane as usize] as char);
                        if mode == 2 {
                            break;
                        }
                    }
                }
            }
        }
        if modifier > 3 {
            return None;
        }
        if emit {
            if modifier & 2 != 0 {
                out = format!("abs({out})");
            }
            if modifier & 1 != 0 {
                out.insert(0, '-');
            }
            if precision != 0 {
                let precision = match precision {
                    1 => "min16f",
                    2 => "min10f",
                    4 => "min16i",
                    5 => "min16u",
                    _ => return None,
                };
                write!(out, " {{{precision}}}").ok()?;
            }
        }
        Some(out)
    }

    fn text(mut self) -> Option<String> {
        let word = self.words[0];
        let op = self.opcode;
        let mut out = OPCODES[op as usize].to_owned();
        let control = (word >> 11) & 0x1fff;
        let mut extra = Vec::new();
        match op {
            3 | 5 | 8 | 13 | 31 | 63 => {
                out.push_str(if word & 0x40000 != 0 { "_nz" } else { "_z" })
            }
            53 => {
                let name = match word >> 11 {
                    0 => "comment",
                    1 => "debug",
                    2 => "opaque",
                    3 => "dcl_immediateConstantBuffer",
                    4 => "shader_message",
                    5 => "clip_plane_mappings",
                    _ => "customdata",
                };
                out = name.into();
            }
            88 | 156 => {
                let dimension = match control & 31 {
                    1 => "buffer",
                    2 => "texture1d",
                    3 => "texture2d",
                    4 => "texture2dms",
                    5 => "texture3d",
                    6 => "texturecube",
                    7 => "texture1darray",
                    8 => "texture2darray",
                    9 => "texture2dmsarray",
                    10 => "texturecubearray",
                    11 => "raw_buffer",
                    12 => "structured_buffer",
                    _ => return None,
                };
                write!(out, "_{dimension}").ok()?;
                if matches!(control & 31, 4 | 9) {
                    write!(out, "({})", (control >> 5) & 127).ok()?;
                }
            }
            89 => extra.push(
                if control & 1 != 0 {
                    "dynamicIndexed"
                } else {
                    "immediateIndexed"
                }
                .to_string(),
            ),
            90 => extra.push(
                match control & 15 {
                    0 => "mode_default",
                    1 => "mode_comparison",
                    2 => "mode_mono",
                    _ => return None,
                }
                .to_string(),
            ),
            98..=100 => {
                let interpolation = [
                    "",
                    "constant",
                    "linear",
                    "linear centroid",
                    "linear noperspective",
                    "linear noperspective centroid",
                    "linear sample",
                    "linear noperspective sample",
                ];
                let qualifier = interpolation.get((control & 15) as usize)?;
                if !qualifier.is_empty() {
                    write!(out, " {qualifier}").ok()?;
                }
            }
            106 => {
                let names = [
                    "refactoringAllowed",
                    "enableDoublePrecisionFloatOps",
                    "forceEarlyDepthStencil",
                    "enableRawAndStructuredBuffers",
                    "skipOptimization",
                    "enableMinimumPrecision",
                    "enableDoubleExtensions",
                    "enableShaderExtensions",
                    "allResourcesBound",
                ];
                let options: Vec<_> = names
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &s)| (control & (1 << i) != 0).then_some(s))
                    .collect();
                if !options.is_empty() {
                    extra.push(options.join(" | "));
                }
            }
            92 | 93 | 147..=151 => extra.push(control.to_string()),
            190 => {
                for (i, label) in ["_t", "_g", "_ugroup", "_uglobal"].iter().enumerate() {
                    if control & (1 << i) != 0 {
                        out.push_str(label);
                    }
                }
            }
            _ if word & 0x2000 != 0 && !matches!(op,88..=106|143..=162) => out.push_str("_sat"),
            _ => (),
        }
        let mut args = Vec::new();
        for _ in 0..operand_count(op) {
            args.push(self.operand(0, true)?);
        }
        if matches!(op, 88 | 156) {
            let types = [
                "unknown",
                "unorm",
                "snorm",
                "sint",
                "uint",
                "float",
                "mixed",
                "double",
                "continued",
                "unused",
            ];
            let desc = self.next()?;
            let mut entries = Vec::new();
            for lane in 0..4 {
                entries.push(*types.get(((desc >> (lane * 4)) & 15) as usize)?);
            }
            write!(out, " ({})", entries.join(",")).ok()?;
        }
        args.extend(extra);
        let tail = &self.words[self.cursor..];
        if tail.len() > 65536 {
            return None;
        }
        for &value in tail {
            args.push(if op == 53 {
                format!("0x{value:08x}")
            } else {
                value.to_string()
            });
        }
        if !args.is_empty() {
            write!(out, " {}", args.join(", ")).ok()?;
        }
        if self.cursor > 1 && word >> 31 != 0 && op != 53 {
            let mut offset = 1;
            while self.words.get(offset - 1)? >> 31 != 0 {
                let ext = *self.words.get(offset)?;
                write!(out, " /* ext=0x{ext:08x} */").ok()?;
                if matches!(op, 120 | 144..=146 | 155) {
                    break;
                }
                offset += 1;
            }
        }
        Some(out)
    }
}
