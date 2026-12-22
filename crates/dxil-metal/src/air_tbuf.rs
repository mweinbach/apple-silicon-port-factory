//! Post-MSC Metal AIR (`MTLB`) typed-buffer software fallback pass.
//!
//! Metal's `MTLTextureTypeTextureBuffer` has two fundamental hardware limits that D3D12
//! does not share:
//! 1. `maxTextureBufferWidth = 2^28` (`268,435,456` elements = `512 MiB` for 16-bit formats,
//!    `1 GiB` for 32-bit formats), whereas D3D12 typed buffer views can address up to 4 GiB.
//! 2. `MTLPixelFormatRGB32{Float,Uint,Sint}` is only supported on Apple GPU Family 10+
//!    (M5 / A19 Pro); Apple7–9 GPUs cannot create native `R32G32B32_*` texture buffers at all.
//!
//! To support both transparently across every Apple Silicon GPU with zero overhead on normal
//! hardware texture buffers:
//! - Bits `40..46` of `IRDescriptorTableEntry.metadata` carry [`SwTypedFormat`] (`0` = native
//!   hardware `texture_buffer_1d`, `1..=47` = software raw-buffer format) and bits `48..60`
//!   carry the 12-bit D3D12 `Shader4ComponentMapping`.
//! - This pass rewrites `@air.{read,write,atomic_fetch_*,fence,get_width}_texture_buffer_1d*`
//!   calls inside MSC's emitted LLVM AIR bitcode **without inserting any instructions into
//!   existing functions**: each call's `arg0` (`%tex = load %ptr`) is replaced in-place with
//!   `%ptr` (pointer to `&IRDescriptorTableEntry.texture_view_id` in `addrspace(2)`) and the
//!   callee is switched to a tiny internal fast-path wrapper.
//! - On the fast path (`sw_fmt == 0`, 99.9% of descriptors), the wrapper loads `%tex` from
//!   `%ptr` and runs the exact native hardware `@air.*_texture_buffer_1d*` instruction.
//! - On the slow path (`sw_fmt != 0`), the wrapper loads `gpu_va` (`i8 addrspace(1)*`) from
//!   `%ptr - 8` and dispatches to a single per-module slow decoder/encoder with exact 64-bit
//!   overflow-safe bounds checking, D3D12 OOB semantics, channel defaults, and 12-bit swizzle.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use crate::bitcode::{
    read_abbrev_record, read_define_abbrev, Abbrev, Bits, Op, BLOCKINFO, CONSTANTS_BLOCK,
    FUNCTION_BLOCK, METADATA_BLOCK, MODULE_BLOCK, TYPE_BLOCK_NEW, VALUE_SYMTAB_BLOCK, W,
};
use crate::reflection::{FunctionConstant, ShaderReflection};
use crate::runtime::{SwTypedFormat, DEFAULT_SWIZZLE, SWIZZLE_OFFSET, SW_FORMAT_OFFSET};

// ---------------------------------------------------------------------------
// Metal Function Constant specialization interface
// ---------------------------------------------------------------------------

/// Metal function constant name (`ulong`, `MTLDataType::ULong = 85`) carrying the bitmask of
/// software typed-buffer formats active for reads, `get_width`, and `fence`.
///
/// - Bits `1..=47`: `1u64 << (SwTypedFormat as u32)` for each software typed-buffer format that
///   has been created as an SRV or UAV.
/// - Bit `0` ([`TBUF_SWIZZLE_BIT`]): `1` if any software typed-buffer SRV uses a non-identity
///   `Shader4ComponentMapping`.
///
/// When not supplied in `MTLFunctionConstantValues`, `@air.is_function_constant_defined`
/// evaluates to `false` and the shader defaults to `u64::MAX` (all 47 formats + swizzle).
pub const TBUF_READ_MASK_FC_NAME: &str = "__port_tbuf_read_mask";

/// Metal function constant name (`ulong`, `MTLDataType::ULong = 85`) carrying the bitmask of
/// software typed-buffer formats active for UAV writes and atomics (`bits 1..=47`).
pub const TBUF_WRITE_MASK_FC_NAME: &str = "__port_tbuf_write_mask";

/// Bit 0 of [`TBUF_READ_MASK_FC_NAME`]: enables non-identity 12-bit `Shader4ComponentMapping`
/// swizzle in slow software typed-buffer read helpers.
pub const TBUF_SWIZZLE_BIT: u64 = 1u64 << 0;

/// Raw `MTLDataType::ULong` (`0x55 = 85`) encoded in `MTLB` `PUBLIC_METADATA` `CNST` entries
/// and [`FunctionConstant::ty`].
pub const TBUF_MTL_ULONG_TYPE: u32 = 85;

const TBUF_DEFAULT_READ_FC_INDEX: u16 = 65000;
const TBUF_DEFAULT_WRITE_FC_INDEX: u16 = 65001;

/// Returns the function-constant bit position for software format `fmt` (bits `1..=47`).
#[inline]
pub const fn tbuf_format_bit(fmt: SwTypedFormat) -> u64 {
    1u64 << (fmt as u32)
}

/// Bitmask covering all 47 `SwTypedFormat` discriminants (`bits 1..=47`).
pub const ALL_SW_FORMATS_MASK: u64 = ((1u64 << 48) - 1) & !1u64;

const ALL_READ_UINT_MASK: u64 = tbuf_format_bit(SwTypedFormat::R32Uint)
    | tbuf_format_bit(SwTypedFormat::R32G32Uint)
    | tbuf_format_bit(SwTypedFormat::R32G32B32Uint)
    | tbuf_format_bit(SwTypedFormat::R32G32B32A32Uint)
    | tbuf_format_bit(SwTypedFormat::R16Uint)
    | tbuf_format_bit(SwTypedFormat::R16G16Uint)
    | tbuf_format_bit(SwTypedFormat::R16G16B16A16Uint)
    | tbuf_format_bit(SwTypedFormat::R8Uint)
    | tbuf_format_bit(SwTypedFormat::R8G8Uint)
    | tbuf_format_bit(SwTypedFormat::R8G8B8A8Uint)
    | tbuf_format_bit(SwTypedFormat::R10G10B10A2Uint);

const ALL_READ_SINT_MASK: u64 = tbuf_format_bit(SwTypedFormat::R32Sint)
    | tbuf_format_bit(SwTypedFormat::R32G32Sint)
    | tbuf_format_bit(SwTypedFormat::R32G32B32Sint)
    | tbuf_format_bit(SwTypedFormat::R32G32B32A32Sint)
    | tbuf_format_bit(SwTypedFormat::R16Sint)
    | tbuf_format_bit(SwTypedFormat::R16G16Sint)
    | tbuf_format_bit(SwTypedFormat::R16G16B16A16Sint)
    | tbuf_format_bit(SwTypedFormat::R8Sint)
    | tbuf_format_bit(SwTypedFormat::R8G8Sint)
    | tbuf_format_bit(SwTypedFormat::R8G8B8A8Sint);

const ALL_READ_F32_MASK: u64 = tbuf_format_bit(SwTypedFormat::R32Float)
    | tbuf_format_bit(SwTypedFormat::R32G32Float)
    | tbuf_format_bit(SwTypedFormat::R32G32B32Float)
    | tbuf_format_bit(SwTypedFormat::R32G32B32A32Float)
    | tbuf_format_bit(SwTypedFormat::R16Float)
    | tbuf_format_bit(SwTypedFormat::R16G16Float)
    | tbuf_format_bit(SwTypedFormat::R16G16B16A16Float)
    | tbuf_format_bit(SwTypedFormat::R8Unorm)
    | tbuf_format_bit(SwTypedFormat::R8G8Unorm)
    | tbuf_format_bit(SwTypedFormat::R8G8B8A8Unorm)
    | tbuf_format_bit(SwTypedFormat::B8G8R8A8Unorm)
    | tbuf_format_bit(SwTypedFormat::B8G8R8X8Unorm)
    | tbuf_format_bit(SwTypedFormat::A8Unorm)
    | tbuf_format_bit(SwTypedFormat::R8G8B8A8UnormSrgb)
    | tbuf_format_bit(SwTypedFormat::B8G8R8A8UnormSrgb)
    | tbuf_format_bit(SwTypedFormat::R8Snorm)
    | tbuf_format_bit(SwTypedFormat::R8G8Snorm)
    | tbuf_format_bit(SwTypedFormat::R8G8B8A8Snorm)
    | tbuf_format_bit(SwTypedFormat::R16Unorm)
    | tbuf_format_bit(SwTypedFormat::R16G16Unorm)
    | tbuf_format_bit(SwTypedFormat::R16G16B16A16Unorm)
    | tbuf_format_bit(SwTypedFormat::R16Snorm)
    | tbuf_format_bit(SwTypedFormat::R16G16Snorm)
    | tbuf_format_bit(SwTypedFormat::R16G16B16A16Snorm)
    | tbuf_format_bit(SwTypedFormat::R10G10B10A2Unorm)
    | tbuf_format_bit(SwTypedFormat::R11G11B10Float);

const ALL_WRITE_UINT_MASK: u64 = ALL_READ_UINT_MASK;
const ALL_WRITE_SINT_MASK: u64 = ALL_READ_SINT_MASK;

const ALL_WRITE_F32_MASK: u64 = ALL_READ_F32_MASK
    & !tbuf_format_bit(SwTypedFormat::R8G8B8A8UnormSrgb)
    & !tbuf_format_bit(SwTypedFormat::B8G8R8A8UnormSrgb);

/// Returns `(has_read_mask_fc, has_write_mask_fc)` for a shader's reflection metadata.
#[inline]
pub fn shader_tbuf_fc_flags(refl: &ShaderReflection) -> (bool, bool) {
    let mut has_read = false;
    let mut has_write = false;
    for fc in &refl.function_constants {
        if fc.name == TBUF_READ_MASK_FC_NAME {
            has_read = true;
        } else if fc.name == TBUF_WRITE_MASK_FC_NAME {
            has_write = true;
        }
    }
    (has_read, has_write)
}

/// Output of [`rewrite_metallib_typed_buffers_info`].
pub struct RewrittenMetallib {
    pub metallib: Vec<u8>,
    pub has_read_mask_fc: bool,
    pub has_write_mask_fc: bool,
}

impl RewrittenMetallib {
    /// Registers any injected typed-buffer specialization function constants on `refl`.
    pub fn apply_reflection(&self, refl: &mut ShaderReflection) {
        if self.has_read_mask_fc {
            refl.needs_function_constants = true;
            if !refl.function_constants.iter().any(|f| f.name == TBUF_READ_MASK_FC_NAME) {
                refl.function_constants.push(FunctionConstant {
                    name: TBUF_READ_MASK_FC_NAME.to_string(),
                    ty: TBUF_MTL_ULONG_TYPE,
                });
            }
        }
        if self.has_write_mask_fc {
            refl.needs_function_constants = true;
            if !refl.function_constants.iter().any(|f| f.name == TBUF_WRITE_MASK_FC_NAME) {
                refl.function_constants.push(FunctionConstant {
                    name: TBUF_WRITE_MASK_FC_NAME.to_string(),
                    ty: TBUF_MTL_ULONG_TYPE,
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// LLVM Bitcode v2 / AIR 2.9 block and record constants
// ---------------------------------------------------------------------------

const PARAMATTR_BLOCK: u64 = 9;
const PARAMATTR_GROUP_BLOCK: u64 = 10;
const METADATA_ATTACHMENT_BLOCK: u64 = 16;
const USELIST_BLOCK: u64 = 18;
const STRTAB_BLOCK: u64 = 23;
const SYMTAB_BLOCK: u64 = 25;

const PARAMATTR_CODE_ENTRY: u64 = 2;
const PARAMATTR_GRP_CODE_ENTRY: u64 = 3;
const ATTR_ALWAYSINLINE: u64 = 2;
const ATTR_NOINLINE: u64 = 14;
const ATTR_NOUNWIND: u64 = 18;
const ATTR_READNONE: u64 = 20;
const ATTR_READONLY: u64 = 21;
const ATTR_COLD: u64 = 36;
const ATTR_WILLRETURN: u64 = 61;

const BLOCKINFO_CODE_SETBID: u64 = 1;

const MODULE_CODE_VERSION: u64 = 1;
const MODULE_CODE_SECTIONNAME: u64 = 5;
const MODULE_CODE_GLOBALVAR: u64 = 7;
const MODULE_CODE_FUNCTION: u64 = 8;
const MODULE_CODE_ALIAS_OLD: u64 = 9;
const MODULE_CODE_VSTOFFSET: u64 = 13;
const MODULE_CODE_ALIAS: u64 = 14;
const MODULE_CODE_IFUNC: u64 = 17;

const METADATA_STRING_OLD: u64 = 1;
const METADATA_VALUE: u64 = 2;
const METADATA_NODE: u64 = 3;
const METADATA_NAME: u64 = 4;
const METADATA_DISTINCT_NODE: u64 = 5;
const METADATA_KIND: u64 = 6;
const METADATA_LOCATION: u64 = 7;
const METADATA_NAMED_NODE: u64 = 10;
const METADATA_ATTACHMENT: u64 = 11;
const METADATA_STRINGS: u64 = 35;
const METADATA_GLOBAL_DECL_ATTACHMENT: u64 = 36;
const METADATA_INDEX_OFFSET: u64 = 38;
const METADATA_INDEX: u64 = 39;

const TYPE_CODE_NUMENTRY: u64 = 1;
const TYPE_CODE_VOID: u64 = 2;
const TYPE_CODE_FLOAT: u64 = 3;
const TYPE_CODE_INTEGER: u64 = 7;
const TYPE_CODE_POINTER: u64 = 8;
const TYPE_CODE_FUNCTION_OLD: u64 = 9;
const TYPE_CODE_HALF: u64 = 10;
const TYPE_CODE_ARRAY: u64 = 11;
const TYPE_CODE_VECTOR: u64 = 12;
const TYPE_CODE_STRUCT_ANON: u64 = 18;
const TYPE_CODE_STRUCT_NAME: u64 = 19;
const TYPE_CODE_STRUCT_NAMED: u64 = 20;
const TYPE_CODE_FUNCTION: u64 = 21;

const CST_CODE_SETTYPE: u64 = 1;
const CST_CODE_NULL: u64 = 2;
const CST_CODE_UNDEF: u64 = 3;
const CST_CODE_INTEGER: u64 = 4;
const CST_CODE_WIDE_INTEGER: u64 = 5;
const CST_CODE_FLOAT: u64 = 6;
const CST_CODE_AGGREGATE: u64 = 7;
const CST_CODE_CE_BINOP: u64 = 10;
const CST_CODE_CE_CAST: u64 = 11;
const CST_CODE_CE_GEP: u64 = 12;
const CST_CODE_CE_SELECT: u64 = 13;
const CST_CODE_CE_EXTRACTELT: u64 = 14;
const CST_CODE_CE_INSERTELT: u64 = 15;
const CST_CODE_CE_SHUFFLEVEC: u64 = 16;
const CST_CODE_CE_CMP: u64 = 17;
const CST_CODE_CE_SHUFVEC_EX: u64 = 19;
const CST_CODE_CE_INBOUNDS_GEP: u64 = 20;
const CST_CODE_DATA: u64 = 22;
const CST_CODE_CE_GEP_WITH_INRANGE_INDEX: u64 = 24;
const CST_CODE_CE_UNOP: u64 = 25;
const CST_CODE_POISON: u64 = 26;

const VST_CODE_ENTRY: u64 = 1;
const VST_CODE_FNENTRY: u64 = 3;

const FUNC_CODE_DECLAREBLOCKS: u64 = 1;
const FUNC_CODE_INST_BINOP: u64 = 2;
const FUNC_CODE_INST_CAST: u64 = 3;
const FUNC_CODE_INST_GEP_OLD: u64 = 4;
const FUNC_CODE_INST_SELECT: u64 = 5;
const FUNC_CODE_INST_EXTRACTELT: u64 = 6;
const FUNC_CODE_INST_INSERTELT: u64 = 7;
const FUNC_CODE_INST_SHUFFLEVEC: u64 = 8;
const FUNC_CODE_INST_CMP: u64 = 9;
const FUNC_CODE_INST_RET: u64 = 10;
const FUNC_CODE_INST_BR: u64 = 11;
const FUNC_CODE_INST_SWITCH: u64 = 12;
const FUNC_CODE_INST_INVOKE: u64 = 13;
const FUNC_CODE_INST_UNREACHABLE: u64 = 15;
const FUNC_CODE_INST_PHI: u64 = 16;
const FUNC_CODE_INST_ALLOCA: u64 = 19;
const FUNC_CODE_INST_LOAD: u64 = 20;
const FUNC_CODE_INST_VAARG: u64 = 23;
const FUNC_CODE_INST_STORE_OLD: u64 = 24;
const FUNC_CODE_INST_EXTRACTVAL: u64 = 26;
const FUNC_CODE_INST_INSERTVAL: u64 = 27;
const FUNC_CODE_INST_CMP2: u64 = 28;
const FUNC_CODE_INST_VSELECT: u64 = 29;
const FUNC_CODE_INST_INBOUNDS_GEP_OLD: u64 = 30;
const FUNC_CODE_INST_INDIRECTBR: u64 = 31;
const FUNC_CODE_DEBUG_LOC_AGAIN: u64 = 33;
const FUNC_CODE_INST_CALL: u64 = 34;
const FUNC_CODE_DEBUG_LOC: u64 = 35;
const FUNC_CODE_INST_FENCE: u64 = 36;
const FUNC_CODE_INST_CMPXCHG_OLD: u64 = 37;
const FUNC_CODE_INST_ATOMICRMW_OLD: u64 = 38;
const FUNC_CODE_INST_RESUME: u64 = 39;
const FUNC_CODE_INST_LANDINGPAD_OLD: u64 = 40;
const FUNC_CODE_INST_LOADATOMIC: u64 = 41;
const FUNC_CODE_INST_STOREATOMIC_OLD: u64 = 42;
const FUNC_CODE_INST_GEP: u64 = 43;
const FUNC_CODE_INST_STORE: u64 = 44;
const FUNC_CODE_INST_STOREATOMIC: u64 = 45;
const FUNC_CODE_INST_CMPXCHG: u64 = 46;
const FUNC_CODE_INST_LANDINGPAD: u64 = 47;
const FUNC_CODE_INST_UNOP: u64 = 56;
const FUNC_CODE_INST_FREEZE: u64 = 58;
const FUNC_CODE_INST_ATOMICRMW: u64 = 59;

// LLVM BinaryOps
const BINOP_ADD: u64 = 0; // add / fadd
const BINOP_SUB: u64 = 1; // sub / fsub
const BINOP_MUL: u64 = 2; // mul / fmul
const BINOP_UDIV: u64 = 3;
const BINOP_SHL: u64 = 7;
const BINOP_LSHR: u64 = 8;
const BINOP_AND: u64 = 10;
const BINOP_OR: u64 = 11;

// LLVM CastOps
const CAST_TRUNC: u64 = 0;
const CAST_ZEXT: u64 = 1;
const CAST_SEXT: u64 = 2;
const CAST_FPTOUI: u64 = 3;
const CAST_FPTOSI: u64 = 4;
const CAST_UITOFP: u64 = 5;
const CAST_SITOFP: u64 = 6;
const CAST_FPEXT: u64 = 8;
const CAST_BITCAST: u64 = 11;

// LLVM Cmp predicates
const FCMP_OGT: u64 = 2;
const FCMP_OGE: u64 = 3;
const FCMP_OLT: u64 = 4;
const FCMP_OLE: u64 = 5;
const ICMP_EQ: u64 = 32;
const ICMP_NE: u64 = 33;
const ICMP_UGT: u64 = 34;
const ICMP_UGE: u64 = 35;
const ICMP_ULT: u64 = 36;
const ICMP_ULE: u64 = 37;
const ICMP_SGT: u64 = 38;
const ICMP_SLT: u64 = 40;

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 (for Apple MTLB `HASH` tag)
// ---------------------------------------------------------------------------

/// FIPS 180-4 digest used for Metal libraries and portable inventories.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    #[cfg(target_vendor = "apple")]
    if let Ok(len) = u32::try_from(data.len()) {
        extern "C" {
            fn CC_SHA256(data: *const core::ffi::c_void, len: u32, md: *mut u8) -> *mut u8;
        }
        let mut out = [0u8; 32];
        let ptr = if len == 0 { core::ptr::null() } else { data.as_ptr().cast() };
        unsafe { CC_SHA256(ptr, len, out.as_mut_ptr()) };
        return out;
    }
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity((data.len() + 9 + 63) & !63);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    let mut w = [0u32; 64];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// Apple MTLB (.metallib) container repacker
// ---------------------------------------------------------------------------

#[inline]
fn rd_u16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}
#[inline]
fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}
#[inline]
fn rd_u64(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

struct MtlbFnEntry {
    hash_val_off: usize,
    offt_val_off: usize,
    mdsz_val_off: usize,
    pub_rel_off: u64,
    bc_rel_off: u64,
    bc_len: u64,
}

/// Scans one `PUBLIC_METADATA` entry at `pub_sec[entry_off..]` to collect existing `CNST`
/// function-constant indices and return the byte range `(entry_off, entry_end)` including `ENDT`.
fn scan_pub_entry_fc_indices(
    pub_sec: &[u8],
    entry_off: usize,
    used_indices: &mut HashSet<u16>,
) -> Option<usize> {
    if entry_off.checked_add(8)? > pub_sec.len() {
        return None;
    }
    let mut p = entry_off + 4;
    while p + 4 <= pub_sec.len() {
        let tag = &pub_sec[p..p + 4];
        if tag == b"ENDT" {
            return Some(p + 4);
        }
        let sz = rd_u16(pub_sec, p + 4)? as usize;
        let val_off = p + 6;
        let val_end = val_off.checked_add(sz)?;
        if val_end > pub_sec.len() {
            return None;
        }
        if tag == b"CNST" && sz >= 2 {
            let count = rd_u16(pub_sec, val_off)? as usize;
            let mut cp = val_off + 2;
            for _ in 0..count {
                let nul = pub_sec[cp..val_end].iter().position(|&b| b == 0)?;
                let after_name = cp + nul + 1;
                // [u8 type][u16 index][u8 required]
                if after_name + 4 > val_end {
                    return None;
                }
                let idx = rd_u16(pub_sec, after_name + 1)?;
                used_indices.insert(idx);
                cp = after_name + 4;
            }
        }
        p = val_end;
    }
    None
}

/// Appends optional `ulong` (`Required = 0`) function constants `(name, index)` to a single
/// `PUBLIC_METADATA` entry starting at `pub_sec[entry_off..]`, preserving the original
/// `DataSize` header convention (MSC includes the 4-byte `u32` size field; `metallib` CLI
/// excludes it).
fn append_pub_entry_fcs(
    pub_sec: &[u8],
    entry_off: usize,
    extra_fcs: &[(&str, u16)],
) -> Option<Vec<u8>> {
    let mut dummy = HashSet::new();
    let entry_end = scan_pub_entry_fc_indices(pub_sec, entry_off, &mut dummy)?;
    let orig = &pub_sec[entry_off..entry_end];
    if extra_fcs.is_empty() {
        return Some(orig.to_vec());
    }
    let orig_ds = rd_u32(orig, 0)? as usize;
    let orig_len = orig.len();
    let includes_header = orig_ds == orig_len;

    let mut encoded_extra = Vec::new();
    for &(name, idx) in extra_fcs {
        encoded_extra.extend_from_slice(name.as_bytes());
        encoded_extra.push(0);
        encoded_extra.push(TBUF_MTL_ULONG_TYPE as u8);
        encoded_extra.extend_from_slice(&idx.to_le_bytes());
        encoded_extra.push(0); // Required = No (`air.is_function_constant_defined`)
    }

    let mut out = Vec::with_capacity(orig_len + encoded_extra.len() + 16);
    out.extend_from_slice(&0u32.to_le_bytes()); // DataSize placeholder

    let mut p = 4usize;
    let mut merged_cnst = false;
    while p + 4 <= orig_len {
        let tag = &orig[p..p + 4];
        if tag == b"ENDT" {
            if !merged_cnst {
                let cnst_sz = 2usize.checked_add(encoded_extra.len())?;
                let cnst_sz_u16 = u16::try_from(cnst_sz).ok()?;
                let cnt_u16 = u16::try_from(extra_fcs.len()).ok()?;
                out.extend_from_slice(b"CNST");
                out.extend_from_slice(&cnst_sz_u16.to_le_bytes());
                out.extend_from_slice(&cnt_u16.to_le_bytes());
                out.extend_from_slice(&encoded_extra);
            }
            out.extend_from_slice(b"ENDT");
            break;
        }
        let sz = rd_u16(orig, p + 4)? as usize;
        let val_off = p + 6;
        let val_end = val_off.checked_add(sz)?;
        if tag == b"CNST" && sz >= 2 && !merged_cnst {
            let old_cnt = rd_u16(orig, val_off)? as usize;
            let new_cnt = u16::try_from(old_cnt.checked_add(extra_fcs.len())?).ok()?;
            let new_sz = u16::try_from(sz.checked_add(encoded_extra.len())?).ok()?;
            out.extend_from_slice(b"CNST");
            out.extend_from_slice(&new_sz.to_le_bytes());
            out.extend_from_slice(&new_cnt.to_le_bytes());
            out.extend_from_slice(&orig[val_off + 2..val_end]);
            out.extend_from_slice(&encoded_extra);
            merged_cnst = true;
        } else {
            out.extend_from_slice(&orig[p..val_end]);
        }
        p = val_end;
    }

    let new_ds = if includes_header { out.len() } else { out.len().checked_sub(4)? };
    out[0..4].copy_from_slice(&(new_ds as u32).to_le_bytes());
    Some(out)
}

fn pick_unused_fc_index(used: &mut HashSet<u16>, preferred: u16) -> Option<u16> {
    if used.insert(preferred) {
        return Some(preferred);
    }
    for cand in (1u16..=65534).rev() {
        if used.insert(cand) {
            return Some(cand);
        }
    }
    None
}

/// Rewrites every AIR bitcode module inside an Apple `MTLB` `.metallib` container to add the
/// software typed-buffer fallback path for oversized (`> 2^28` elements) and unsupported
/// (`R32G32B32_*` on Apple7–9) typed buffer descriptors, gated by optional Metal function
/// constants (`__port_tbuf_read_mask` / `__port_tbuf_write_mask`) so the Metal compiler
/// dead-code-eliminates inactive formats and swizzle paths per pipeline.
///
/// Returns `None` if the metallib contains no `texture_buffer_1d` operations (or cannot be
/// parsed cleanly), leaving the original bytes untouched.
pub fn rewrite_metallib_typed_buffers(metallib: &[u8]) -> Option<Vec<u8>> {
    rewrite_metallib_typed_buffers_info(metallib).map(|r| r.metallib)
}

/// Like [`rewrite_metallib_typed_buffers`], also returning which function constants were
/// injected so [`ShaderReflection`] can record them.
pub fn rewrite_metallib_typed_buffers_info(metallib: &[u8]) -> Option<RewrittenMetallib> {
    if metallib.len() < 88 || &metallib[0..4] != b"MTLB" {
        return None;
    }
    // Quick pre-scan: avoid parsing bitcode at all if the metallib doesn't mention texture_buffer_1d.
    if !metallib.windows(17).any(|w| w == b"texture_buffer_1d") {
        return None;
    }
    let fsize = rd_u64(metallib, 16)? as usize;
    let fn_off = rd_u64(metallib, 24)? as usize;
    let pub_off = rd_u64(metallib, 40)? as usize;
    let pub_sz = rd_u64(metallib, 48)? as usize;
    let priv_off = rd_u64(metallib, 56)? as usize;
    let priv_sz = rd_u64(metallib, 64)? as usize;
    let bc_off = rd_u64(metallib, 72)? as usize;
    let bc_sz = rd_u64(metallib, 80)? as usize;
    if fsize > metallib.len()
        || fn_off + 4 > pub_off
        || pub_off.checked_add(pub_sz)? > priv_off
        || priv_off.checked_add(priv_sz)? > bc_off
        || bc_off.checked_add(bc_sz)? > fsize
    {
        return None;
    }

    let fn_count = rd_u32(metallib, fn_off)? as usize;
    if fn_count == 0 || fn_count > 1024 {
        return None;
    }

    // Parse each function entry in `fn_list` (each starts with u32 entry_size, tags, `ENDT`).
    let mut pos = fn_off + 4;
    let mut entries = Vec::with_capacity(fn_count);
    for _ in 0..fn_count {
        let entry_sz = rd_u32(metallib, pos)? as usize;
        let entry_end = pos.checked_add(entry_sz)?;
        if entry_end > pub_off {
            return None;
        }
        let mut p = pos + 4;
        let mut hash_val_off = None;
        let mut offt_val_off = None;
        let mut mdsz_val_off = None;
        let mut pub_rel_off = 0u64;
        let mut bc_rel_off = 0u64;
        let mut bc_len = 0u64;
        while p + 4 <= entry_end {
            let tag = &metallib[p..p + 4];
            if tag == b"ENDT" {
                break;
            }
            let sz = rd_u16(metallib, p + 4)? as usize;
            let val_off = p + 6;
            if val_off.checked_add(sz)? > entry_end {
                return None;
            }
            if tag == b"HASH" && sz == 32 {
                hash_val_off = Some(val_off);
            } else if tag == b"OFFT" && sz == 24 {
                offt_val_off = Some(val_off);
                pub_rel_off = rd_u64(metallib, val_off)?;
                bc_rel_off = rd_u64(metallib, val_off + 16)?;
            } else if tag == b"MDSZ" && sz == 8 {
                mdsz_val_off = Some(val_off);
                bc_len = rd_u64(metallib, val_off)?;
            }
            p = val_off + sz;
        }
        entries.push(MtlbFnEntry {
            hash_val_off: hash_val_off?,
            offt_val_off: offt_val_off?,
            mdsz_val_off: mdsz_val_off?,
            pub_rel_off,
            bc_rel_off,
            bc_len,
        });
        pos = entry_end;
    }

    // Collect existing function-constant indices across all PUBLIC_METADATA entries so our
    // injected indices never collide with converter-emitted constants.
    let pub_sec = &metallib[pub_off..pub_off + pub_sz];
    let mut used_fc_indices = HashSet::new();
    for e in &entries {
        scan_pub_entry_fc_indices(pub_sec, e.pub_rel_off as usize, &mut used_fc_indices)?;
    }
    let read_fc_idx = pick_unused_fc_index(&mut used_fc_indices, TBUF_DEFAULT_READ_FC_INDEX)?;
    let write_fc_idx = pick_unused_fc_index(&mut used_fc_indices, TBUF_DEFAULT_WRITE_FC_INDEX)?;

    // Collect distinct bitcode slices (multiple functions in a library may share one module).
    let mut slices: Vec<(u64, u64)> = entries.iter().map(|e| (e.bc_rel_off, e.bc_len)).collect();
    slices.sort_unstable();
    slices.dedup();
    // Ensure slices are contiguous & non-overlapping inside `[0 .. bc_sz]`.
    let mut cursor = 0u64;
    for &(rel, len) in &slices {
        if rel < cursor || rel.checked_add(len)? > bc_sz as u64 {
            return None;
        }
        cursor = rel + len;
    }

    let mut new_bc_section = Vec::with_capacity(bc_sz + 4096);
    let mut slice_map: HashMap<(u64, u64), (u64, u64, [u8; 32], bool, bool)> = HashMap::new();
    let mut any_changed = false;
    let mut any_read_fc = false;
    let mut any_write_fc = false;
    let mut src_cursor = 0usize;

    for &(rel, len) in &slices {
        let rel_u = rel as usize;
        let len_u = len as usize;
        if rel_u > src_cursor {
            new_bc_section.extend_from_slice(&metallib[bc_off + src_cursor..bc_off + rel_u]);
        }
        let orig_wrapped = &metallib[bc_off + rel_u..bc_off + rel_u + len_u];
        let new_rel = new_bc_section.len() as u64;
        if let Some(rw) = rewrite_wrapped_air(orig_wrapped, read_fc_idx, write_fc_idx) {
            any_changed = true;
            any_read_fc |= rw.has_read_fc;
            any_write_fc |= rw.has_write_fc;
            let h = sha256(&rw.bytes);
            let nlen = rw.bytes.len() as u64;
            new_bc_section.extend_from_slice(&rw.bytes);
            slice_map.insert((rel, len), (new_rel, nlen, h, rw.has_read_fc, rw.has_write_fc));
        } else {
            let h = sha256(orig_wrapped);
            new_bc_section.extend_from_slice(orig_wrapped);
            slice_map.insert((rel, len), (new_rel, len, h, false, false));
        }
        src_cursor = rel_u + len_u;
    }
    if !any_changed {
        return None;
    }
    if src_cursor < bc_sz {
        new_bc_section.extend_from_slice(&metallib[bc_off + src_cursor..bc_off + bc_sz]);
    }

    // Rebuild PUBLIC_METADATA with injected optional function-constant declarations (`CNST`).
    let mut new_pub_section = Vec::with_capacity(pub_sz + entries.len() * 64);
    let mut pub_map: HashMap<(u64, bool, bool), u64> = HashMap::new();
    let mut new_entry_pub_offs: Vec<u64> = Vec::with_capacity(entries.len());
    for e in &entries {
        let &(_, _, _, has_r, has_w) = slice_map.get(&(e.bc_rel_off, e.bc_len))?;
        let key = (e.pub_rel_off, has_r, has_w);
        let new_pub_rel = if let Some(&existing) = pub_map.get(&key) {
            existing
        } else {
            let mut extra = Vec::with_capacity(2);
            if has_r {
                extra.push((TBUF_READ_MASK_FC_NAME, read_fc_idx));
            }
            if has_w {
                extra.push((TBUF_WRITE_MASK_FC_NAME, write_fc_idx));
            }
            let updated = append_pub_entry_fcs(pub_sec, e.pub_rel_off as usize, &extra)?;
            let off = new_pub_section.len() as u64;
            new_pub_section.extend_from_slice(&updated);
            pub_map.insert(key, off);
            off
        };
        new_entry_pub_offs.push(new_pub_rel);
    }

    let pub_delta = new_pub_section.len() as i64 - pub_sz as i64;
    let bc_delta = new_bc_section.len() as i64 - bc_sz as i64;
    let total_delta = pub_delta + bc_delta;
    let new_fsize = (fsize as i64 + total_delta) as usize;
    let new_priv_off = (priv_off as i64 + pub_delta) as u64;
    let new_bc_off = (bc_off as i64 + pub_delta) as u64;

    let mut out = Vec::with_capacity(new_fsize);
    out.extend_from_slice(&metallib[..pub_off]);
    out.extend_from_slice(&new_pub_section);
    out.extend_from_slice(&metallib[pub_off + pub_sz..bc_off]);
    out.extend_from_slice(&new_bc_section);
    out.extend_from_slice(&metallib[bc_off + bc_sz..fsize]);

    // Update MTLB header `fsize`, `pub_sz`, `priv_off`, `bc_off`, and `bc_sz`.
    out[16..24].copy_from_slice(&(new_fsize as u64).to_le_bytes());
    out[48..56].copy_from_slice(&(new_pub_section.len() as u64).to_le_bytes());
    out[56..64].copy_from_slice(&new_priv_off.to_le_bytes());
    out[72..80].copy_from_slice(&new_bc_off.to_le_bytes());
    out[80..88].copy_from_slice(&(new_bc_section.len() as u64).to_le_bytes());

    // Update each function entry's `HASH`, `OFFT.{pub_rel_off, bc_rel_off}`, and `MDSZ`.
    let mut combined_hash_input = Vec::with_capacity(entries.len() * 32);
    for (e, &new_pub_rel) in entries.iter().zip(new_entry_pub_offs.iter()) {
        let &(new_rel, new_len, h, _, _) = slice_map.get(&(e.bc_rel_off, e.bc_len))?;
        out[e.hash_val_off..e.hash_val_off + 32].copy_from_slice(&h);
        out[e.offt_val_off..e.offt_val_off + 8].copy_from_slice(&new_pub_rel.to_le_bytes());
        out[e.offt_val_off + 16..e.offt_val_off + 24].copy_from_slice(&new_rel.to_le_bytes());
        out[e.mdsz_val_off..e.mdsz_val_off + 8].copy_from_slice(&new_len.to_le_bytes());
        combined_hash_input.extend_from_slice(&h);
    }
    let uuid_hash = sha256(&combined_hash_input);

    // Update trailing library-level tags between the end of `fn_list` entries and `pub_off`
    // (`HDYN`, `RLST`, `UUID`, etc.).
    let pub_end_old = (pub_off + pub_sz) as u64;
    let bc_end_old = (bc_off + bc_sz) as u64;
    let mut p = pos;
    while p + 4 <= pub_off {
        let tag = &out[p..p + 4];
        if tag == b"ENDT" {
            break;
        }
        let sz = rd_u16(&out, p + 4)? as usize;
        let val_off = p + 6;
        if val_off.checked_add(sz)? > pub_off {
            break;
        }
        if (tag == b"HDYN" || tag == b"RLST" || tag == b"HREL" || tag == b"RFLT") && sz == 16 {
            let old_off = rd_u64(&out, val_off)?;
            let shift = if old_off >= bc_end_old {
                total_delta
            } else if old_off >= pub_end_old {
                pub_delta
            } else {
                0
            };
            if shift != 0 {
                let shifted = (old_off as i64 + shift) as u64;
                out[val_off..val_off + 8].copy_from_slice(&shifted.to_le_bytes());
            }
        } else if tag == b"UUID" && sz == 16 {
            out[val_off..val_off + 16].copy_from_slice(&uuid_hash[..16]);
        }
        p = val_off + sz;
    }

    Some(RewrittenMetallib {
        metallib: out,
        has_read_mask_fc: any_read_fc,
        has_write_mask_fc: any_write_fc,
    })
}

struct RewrittenAir {
    bytes: Vec<u8>,
    has_read_fc: bool,
    has_write_fc: bool,
}

fn rewrite_wrapped_air(wrapped: &[u8], read_fc_idx: u16, write_fc_idx: u16) -> Option<RewrittenAir> {
    // Standard 20-byte LLVM bitcode wrapper: magic=0x0B17C0DE, version, offset, size, cpu_type.
    if wrapped.len() >= 20 && rd_u32(wrapped, 0)? == 0x0B17_C0DE {
        let ver = rd_u32(wrapped, 4)?;
        let off = rd_u32(wrapped, 8)? as usize;
        let sz = rd_u32(wrapped, 12)? as usize;
        let cpu = rd_u32(wrapped, 16)?;
        let raw = wrapped.get(off..off.checked_add(sz)?)?;
        let rw = rewrite_air_bitcode_with_fc(raw, read_fc_idx, write_fc_idx)?;
        // Preserve 8-byte / 16-byte section padding pattern from original wrapper.
        let mut out = Vec::with_capacity(20 + rw.bytes.len() + 16);
        out.extend_from_slice(&0x0B17_C0DEu32.to_le_bytes());
        out.extend_from_slice(&ver.to_le_bytes());
        out.extend_from_slice(&20u32.to_le_bytes());
        out.extend_from_slice(&(rw.bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&cpu.to_le_bytes());
        out.extend_from_slice(&rw.bytes);
        while out.len() % 16 != 0 {
            out.push(0);
        }
        Some(RewrittenAir {
            bytes: out,
            has_read_fc: rw.has_read_fc,
            has_write_fc: rw.has_write_fc,
        })
    } else if wrapped.get(0..4) == Some(b"BC\xC0\xDE") {
        rewrite_air_bitcode_with_fc(wrapped, read_fc_idx, write_fc_idx)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Target AIR typed-buffer intrinsics
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum AtomicKind {
    Add,
    Min,
    Max,
    And,
    Or,
    Xor,
    Xchg,
}

impl AtomicKind {
    fn air_global_name(self, signed: bool) -> String {
        match self {
            Self::Xchg => "air.atomic.global.xchg.i32".into(),
            _ => format!(
                "air.atomic.global.{}.{}.i32",
                self.helper_suffix(),
                if signed { "s" } else { "u" }
            ),
        }
    }
    fn helper_suffix(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Min => "min",
            Self::Max => "max",
            Self::And => "and",
            Self::Or => "or",
            Self::Xor => "xor",
            Self::Xchg => "xchg",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum AirTbufOp {
    ReadF32,
    ReadU32,
    ReadS32,
    WriteF32,
    WriteU32,
    WriteS32,
    Fence,
    GetWidth,
    Atomic { kind: AtomicKind, signed: bool },
}

impl AirTbufOp {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "air.read_texture_buffer_1d.v4f32" => Some(Self::ReadF32),
            "air.read_texture_buffer_1d.u.v4i32" => Some(Self::ReadU32),
            "air.read_texture_buffer_1d.s.v4i32" => Some(Self::ReadS32),
            "air.write_texture_buffer_1d.v4f32" => Some(Self::WriteF32),
            "air.write_texture_buffer_1d.u.v4i32" => Some(Self::WriteU32),
            "air.write_texture_buffer_1d.s.v4i32" => Some(Self::WriteS32),
            "air.fence_texture_buffer_1d" => Some(Self::Fence),
            "air.get_width_texture_buffer_1d" => Some(Self::GetWidth),
            "air.atomic_fetch_add_explicit_texture_buffer_1d.u.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Add, signed: false })
            }
            "air.atomic_fetch_add_explicit_texture_buffer_1d.s.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Add, signed: true })
            }
            "air.atomic_fetch_min_explicit_texture_buffer_1d.u.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Min, signed: false })
            }
            "air.atomic_fetch_min_explicit_texture_buffer_1d.s.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Min, signed: true })
            }
            "air.atomic_fetch_max_explicit_texture_buffer_1d.u.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Max, signed: false })
            }
            "air.atomic_fetch_max_explicit_texture_buffer_1d.s.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Max, signed: true })
            }
            "air.atomic_fetch_and_explicit_texture_buffer_1d.u.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::And, signed: false })
            }
            "air.atomic_fetch_and_explicit_texture_buffer_1d.s.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::And, signed: true })
            }
            "air.atomic_fetch_or_explicit_texture_buffer_1d.u.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Or, signed: false })
            }
            "air.atomic_fetch_or_explicit_texture_buffer_1d.s.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Or, signed: true })
            }
            "air.atomic_fetch_xor_explicit_texture_buffer_1d.u.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Xor, signed: false })
            }
            "air.atomic_fetch_xor_explicit_texture_buffer_1d.s.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Xor, signed: true })
            }
            "air.atomic_exchange_explicit_texture_buffer_1d.u.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Xchg, signed: false })
            }
            "air.atomic_exchange_explicit_texture_buffer_1d.s.v4i32" => {
                Some(Self::Atomic { kind: AtomicKind::Xchg, signed: true })
            }
            _ => None,
        }
    }

    fn helper_name(self) -> String {
        match self {
            Self::ReadF32 => "__port_tbuf_read_f32".into(),
            Self::ReadU32 => "__port_tbuf_read_u32".into(),
            Self::ReadS32 => "__port_tbuf_read_s32".into(),
            Self::WriteF32 => "__port_tbuf_write_f32".into(),
            Self::WriteU32 => "__port_tbuf_write_u32".into(),
            Self::WriteS32 => "__port_tbuf_write_s32".into(),
            Self::Fence => "__port_tbuf_fence".into(),
            Self::GetWidth => "__port_tbuf_width".into(),
            Self::Atomic { kind, signed } => {
                format!("__port_tbuf_atomic_{}_{}", kind.helper_suffix(), if signed { "s" } else { "u" })
            }
        }
    }

    fn slow_helper_name(self) -> Option<&'static str> {
        match self {
            Self::ReadF32 => Some("__port_tbuf_read_f32_slow"),
            Self::ReadU32 => Some("__port_tbuf_read_u32_slow"),
            Self::ReadS32 => Some("__port_tbuf_read_s32_slow"),
            Self::WriteF32 => Some("__port_tbuf_write_f32_slow"),
            Self::WriteU32 => Some("__port_tbuf_write_u32_slow"),
            Self::WriteS32 => Some("__port_tbuf_write_s32_slow"),
            _ => None,
        }
    }

    fn is_readonly(self) -> bool {
        matches!(self, Self::ReadF32 | Self::ReadU32 | Self::ReadS32 | Self::GetWidth)
    }

    fn uses_write_fc(self) -> bool {
        matches!(self, Self::WriteF32 | Self::WriteU32 | Self::WriteS32 | Self::Atomic { .. })
    }

    fn relevant_mask(self) -> u64 {
        match self {
            Self::ReadF32 => ALL_READ_F32_MASK,
            Self::ReadU32 => ALL_READ_UINT_MASK,
            Self::ReadS32 => ALL_READ_SINT_MASK,
            Self::WriteF32 => ALL_WRITE_F32_MASK,
            Self::WriteU32 => ALL_WRITE_UINT_MASK,
            Self::WriteS32 => ALL_WRITE_SINT_MASK,
            Self::Atomic { signed: false, .. } => tbuf_format_bit(SwTypedFormat::R32Uint),
            Self::Atomic { signed: true, .. } => tbuf_format_bit(SwTypedFormat::R32Sint),
            Self::GetWidth | Self::Fence => ALL_SW_FORMATS_MASK,
        }
    }
}

// ---------------------------------------------------------------------------
// Low-level bitstream helpers (blob-preserving record reader + bit patcher)
// ---------------------------------------------------------------------------

enum TopBlock<'a> {
    Subblock { id: u64, w: u32, bit_start: usize, bit_end: usize, raw: &'a [u8] },
}

enum BlockItem<'a> {
    Record(u64, Vec<u64>),
    Subblock { id: u64, w: u32, bit_start: usize, bit_end: usize, raw: &'a [u8] },
}

fn parse_blockinfo(data: &[u8], bit_start: usize, bit_end: usize, w: u32, out: &mut HashMap<u64, Vec<Abbrev>>) -> Option<()> {
    let mut b = Bits { data, pos: bit_start };
    let mut cur: Option<u64> = None;
    while b.pos < bit_end {
        match b.read(w)? {
            0 => {
                b.align32();
                break;
            }
            1 => {
                b.vbr(8)?;
                let _sw = b.vbr(4)?;
                b.align32();
                let words = b.read(32)? as usize;
                b.pos = b.pos.checked_add(words * 32)?;
            }
            2 => {
                let a = read_define_abbrev(&mut b)?;
                out.entry(cur?).or_default().push(a);
            }
            3 => {
                let code = b.vbr(6)?;
                let n = b.vbr(6)?;
                let mut ops = Vec::with_capacity(n.min(4096) as usize);
                for _ in 0..n {
                    ops.push(b.vbr(6)?);
                }
                if code == BLOCKINFO_CODE_SETBID {
                    cur = ops.first().copied();
                }
            }
            _ => return None,
        }
    }
    Some(())
}

fn parse_block_items<'a>(
    data: &'a [u8],
    bit_start: usize,
    bit_end: usize,
    w: u32,
    init_abbrevs: &[Abbrev],
) -> Option<Vec<BlockItem<'a>>> {
    let mut b = Bits { data, pos: bit_start };
    let mut abbrevs = init_abbrevs.to_vec();
    let mut out = Vec::new();
    while b.pos < bit_end {
        match b.read(w)? {
            0 => {
                b.align32();
                break;
            }
            1 => {
                let sbid = b.vbr(8)?;
                let sw = b.vbr(4)? as u32;
                b.align32();
                let words = b.read(32)? as usize;
                let sstart = b.pos;
                let send = sstart.checked_add(words * 32)?;
                if send > bit_end || sw < 2 {
                    return None;
                }
                let raw = &data[sstart / 8..send / 8];
                b.pos = send;
                out.push(BlockItem::Subblock { id: sbid, w: sw, bit_start: sstart, bit_end: send, raw });
            }
            2 => abbrevs.push(read_define_abbrev(&mut b)?),
            3 => {
                let code = b.vbr(6)?;
                let n = b.vbr(6)?;
                let mut ops = Vec::with_capacity(n.min(4096) as usize);
                for _ in 0..n {
                    ops.push(b.vbr(6)?);
                }
                out.push(BlockItem::Record(code, ops));
            }
            id => {
                let a = abbrevs.get(id as usize - 4)?.clone();
                let (code, ops) = read_abbrev_record(&mut b, &a)?;
                out.push(BlockItem::Record(code, ops));
            }
        }
    }
    Some(out)
}

fn parse_strtab(data: &[u8], bit_start: usize, bit_end: usize, w: u32) -> Option<Vec<u8>> {
    let mut b = Bits { data, pos: bit_start };
    let mut abbrevs = Vec::new();
    while b.pos < bit_end {
        match b.read(w)? {
            0 => {
                b.align32();
                break;
            }
            2 => abbrevs.push(read_define_abbrev(&mut b)?),
            3 => {
                let code = b.vbr(6)?;
                let n = b.vbr(6)?;
                let mut bytes = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    bytes.push(b.vbr(6)? as u8);
                }
                if code == 1 {
                    return Some(bytes);
                }
            }
            id => {
                let a = abbrevs.get(id as usize - 4)?;
                // Fast path for [Literal(1), Blob]
                if a.len() == 2 && matches!(a[0], Op::Literal(1)) && matches!(a[1], Op::Blob) {
                    let n = b.vbr(6)? as usize;
                    b.align32();
                    let byte_off = b.pos / 8;
                    let slice = data.get(byte_off..byte_off.checked_add(n)?)?;
                    return Some(slice.to_vec());
                }
                let (code, ops) = read_abbrev_record(&mut b, a)?;
                if code == 1 {
                    return Some(ops.into_iter().map(|v| v as u8).collect());
                }
            }
        }
    }
    None
}

fn emit_strtab_block(w: &mut W, strtab: &[u8]) {
    let at = w.enter(2, STRTAB_BLOCK, 3);
    // DEFINE_ABBREV (abbrev id 4): [Literal(1), Blob]
    w.put(2, 3);
    w.vbr(2, 5);
    w.put(1, 1);
    w.vbr(1, 8);
    w.put(0, 1);
    w.put(5, 3);
    // Record using abbrev id 4:
    w.put(4, 3);
    w.vbr(strtab.len() as u64, 6);
    w.align();
    w.out.extend_from_slice(strtab);
    w.bit = w.out.len() * 8;
    w.align();
    w.end(3, at);
}

/// Patch a 32-bit little-endian value at an arbitrary bit offset in `out`.
fn patch_bits_u32(out: &mut [u8], bit_pos: usize, val: u32) {
    for i in 0..32 {
        let bp = bit_pos + i;
        let byte = &mut out[bp / 8];
        let mask = 1u8 << (bp % 8);
        if ((val >> i) & 1) != 0 {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }
}

#[inline]
fn encode_svbr(v: i64) -> u64 {
    if v >= 0 {
        (v as u64) << 1
    } else {
        (((-v) as u64) << 1) | 1
    }
}

#[inline]
fn decode_svbr(v: u64) -> i64 {
    if (v & 1) == 0 {
        (v >> 1) as i64
    } else {
        -((v >> 1) as i64)
    }
}

// ---------------------------------------------------------------------------
// Type table helper (append-only so zero existing type IDs shift)
// ---------------------------------------------------------------------------

struct TypeTable {
    /// Original raw records from `TYPE_BLOCK_NEW` (excluding `NUMENTRY`), preserving `STRUCT_NAME`.
    raw_records: Vec<(u64, Vec<u64>)>,
    /// Indexed by LLVM type ID (only type-defining records, excluding `NUMENTRY` & `STRUCT_NAME`).
    types: Vec<(u64, Vec<u64>)>,
}

impl TypeTable {
    fn from_records(recs: Vec<(u64, Vec<u64>)>) -> Self {
        let mut raw_records = Vec::with_capacity(recs.len());
        let mut types = Vec::with_capacity(recs.len());
        for (c, ops) in recs {
            if c == TYPE_CODE_NUMENTRY {
                continue;
            }
            if c != TYPE_CODE_STRUCT_NAME {
                types.push((c, ops.clone()));
            }
            raw_records.push((c, ops));
        }
        Self { raw_records, types }
    }

    fn get(&self, tid: u64) -> Option<&(u64, Vec<u64>)> {
        self.types.get(tid as usize)
    }

    fn get_fn_sig(&self, ty_id: u64) -> Option<(u64, Vec<u64>)> {
        let (mut rc, mut rops) = self.types.get(ty_id as usize)?.clone();
        if rc == TYPE_CODE_POINTER {
            let pointee = *rops.first()?;
            (rc, rops) = self.types.get(pointee as usize)?.clone();
        }
        match rc {
            TYPE_CODE_FUNCTION if rops.len() >= 2 => Some((rops[1], rops[2..].to_vec())),
            TYPE_CODE_FUNCTION_OLD if rops.len() >= 3 => Some((rops[2], rops[3..].to_vec())),
            _ => None,
        }
    }

    fn pointee_and_addrspace(&self, tid: u64) -> Option<(u64, u64)> {
        let (rc, ops) = self.types.get(tid as usize)?;
        if *rc == TYPE_CODE_POINTER && !ops.is_empty() {
            Some((ops[0], ops.get(1).copied().unwrap_or(0)))
        } else {
            None
        }
    }

    fn val_addrspace(&self, vt: ValTy) -> Option<u64> {
        match vt {
            ValTy::Known(tid) => self.pointee_and_addrspace(tid).map(|(_, a)| a),
            ValTy::Ptr(_, a) | ValTy::AddrSpace(a) => Some(a),
            ValTy::Unknown => None,
        }
    }

    fn intern(&mut self, code: u64, ops: Vec<u64>) -> u64 {
        for (i, (c, o)) in self.types.iter().enumerate() {
            if *c == code && *o == ops {
                return i as u64;
            }
        }
        let id = self.types.len() as u64;
        self.types.push((code, ops.clone()));
        self.raw_records.push((code, ops));
        id
    }

    fn void(&mut self) -> u64 {
        self.intern(TYPE_CODE_VOID, vec![])
    }
    fn int(&mut self, bits: u64) -> u64 {
        self.intern(TYPE_CODE_INTEGER, vec![bits])
    }
    fn half(&mut self) -> u64 {
        self.intern(TYPE_CODE_HALF, vec![])
    }
    fn float(&mut self) -> u64 {
        self.intern(TYPE_CODE_FLOAT, vec![])
    }
    fn vec(&mut self, n: u64, elem: u64) -> u64 {
        self.intern(TYPE_CODE_VECTOR, vec![n, elem])
    }
    fn ptr(&mut self, pointee: u64, addrspace: u64) -> u64 {
        self.intern(TYPE_CODE_POINTER, vec![pointee, addrspace])
    }
    fn func(&mut self, ret: u64, params: &[u64]) -> u64 {
        let mut ops = Vec::with_capacity(2 + params.len());
        ops.push(0); // isVarArg = false
        ops.push(ret);
        ops.extend_from_slice(params);
        self.intern(TYPE_CODE_FUNCTION, ops)
    }
}

/// Core types shared across all emitted software typed-buffer helpers.
#[derive(Clone, Copy)]
struct CommonTypes {
    void: u64,
    i1: u64,
    i8: u64,
    i16: u64,
    i32: u64,
    i64: u64,
    half: u64,
    f32: u64,
    v4i32: u64,
    v4f32: u64,
    i8_p1: u64,
    i16_p1: u64,
    i32_p1: u64,
    f32_p1: u64,
    half_p1: u64,
    i8_p2: u64,
    i64_p2: u64,
    i8_p1_p2: u64,
}

impl CommonTypes {
    fn intern_all(tt: &mut TypeTable) -> Self {
        let void = tt.void();
        let i1 = tt.int(1);
        let i8 = tt.int(8);
        let i16 = tt.int(16);
        let i32 = tt.int(32);
        let i64 = tt.int(64);
        let half = tt.half();
        let f32 = tt.float();
        let v4i32 = tt.vec(4, i32);
        let v4f32 = tt.vec(4, f32);
        let i8_p1 = tt.ptr(i8, 1);
        let i16_p1 = tt.ptr(i16, 1);
        let i32_p1 = tt.ptr(i32, 1);
        let f32_p1 = tt.ptr(f32, 1);
        let half_p1 = tt.ptr(half, 1);
        let i8_p2 = tt.ptr(i8, 2);
        let i64_p2 = tt.ptr(i64, 2);
        let i8_p1_p2 = tt.ptr(i8_p1, 2);
        Self {
            void,
            i1,
            i8,
            i16,
            i32,
            i64,
            half,
            f32,
            v4i32,
            v4f32,
            i8_p1,
            i16_p1,
            i32_p1,
            f32_p1,
            half_p1,
            i8_p2,
            i64_p2,
            i8_p1_p2,
        }
    }
}

// ---------------------------------------------------------------------------
// Existing function-block scanner & value-ID remapper (zero instructions added)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct CallRewrite {
    /// Original instruction record index inside `fitems`.
    item_idx: usize,
    op: AirTbufOp,
    /// Original local value ID of the `%ptr` operand of `load %tex, %ptr` (in `addrspace(2)`).
    ptr_vid: u64,
    /// Type ID of `%tex` (`%struct._texture_buffer_1d_t addrspace(1)*`); `%ptr` has type `ptr(tex_tid, 2)`.
    tex_tid: u64,
    /// Original callee value ID (`@air.*_texture_buffer_1d*`).
    orig_callee_vid: u64,
}

#[derive(Clone, Copy)]
enum ValTy {
    Known(u64),
    Ptr(u64, u64),
    AddrSpace(u64),
    Unknown,
}

fn back_vid(raw: u64, cur_vid: u64) -> Option<u64> {
    let cur32 = cur_vid as u32;
    let v = cur32.wrapping_sub(raw as u32);
    (v < cur32).then_some(v as u64)
}

/// Remaps a relative value operand when `module_val_size` increases from `orig_m` to `orig_m + delta`.
/// Returns `(new_raw, was_forward_ref)`.
fn remap_rel(raw: u64, cur_old: u64, orig_m: u64, delta: u64) -> (u64, bool) {
    if let Some(v_old) = back_vid(raw, cur_old) {
        if v_old < orig_m {
            (raw + delta, false)
        } else {
            (raw, false)
        }
    } else {
        // Forward ref (`v_old >= cur_old >= orig_m`): both shifted by `delta`, diff unchanged.
        (raw, true)
    }
}

/// Remaps an absolute value ID (constant / alloca size / switch case / symtab) when local IDs
/// `>= orig_m` shift by `+delta`.
#[inline]
fn remap_abs(vid: u64, orig_m: u64, delta: u64) -> u64 {
    if vid >= orig_m {
        vid + delta
    } else {
        vid
    }
}

/// Remaps operands of a function-level `CONSTANTS_BLOCK` when local value IDs `>= orig_m`
/// shift by `+delta`. Also appends the constant types to `val_types`.
fn parse_and_remap_fn_constants(
    bitcode: &[u8],
    bit_start: usize,
    bit_end: usize,
    w: u32,
    init_abbrevs: &[Abbrev],
    orig_m: u64,
    delta: u64,
    val_types: &mut Vec<ValTy>,
) -> Option<Vec<(u64, Vec<u64>)>> {
    let items = parse_block_items(bitcode, bit_start, bit_end, w, init_abbrevs)?;
    let mut cur_ty: Option<u64> = None;
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let BlockItem::Record(code, mut ops) = it else {
            return None;
        };
        if code == CST_CODE_SETTYPE {
            cur_ty = ops.first().copied();
            out.push((code, ops));
            continue;
        }
        let ty = cur_ty?;
        if delta != 0 {
            match code {
                CST_CODE_NULL
                | CST_CODE_UNDEF
                | CST_CODE_INTEGER
                | CST_CODE_WIDE_INTEGER
                | CST_CODE_FLOAT
                | CST_CODE_DATA
                | CST_CODE_POISON => {}
                CST_CODE_AGGREGATE => {
                    for v in &mut ops {
                        *v = remap_abs(*v, orig_m, delta);
                    }
                }
                CST_CODE_CE_BINOP => {
                    // [opc, lhs, rhs, (flags)]
                    if ops.len() >= 3 {
                        ops[1] = remap_abs(ops[1], orig_m, delta);
                        ops[2] = remap_abs(ops[2], orig_m, delta);
                    }
                }
                CST_CODE_CE_UNOP => {
                    // [opc, val]
                    if ops.len() >= 2 {
                        ops[1] = remap_abs(ops[1], orig_m, delta);
                    }
                }
                CST_CODE_CE_CAST => {
                    // [opc, opty, val]
                    if ops.len() >= 3 {
                        ops[2] = remap_abs(ops[2], orig_m, delta);
                    }
                }
                CST_CODE_CE_SELECT => {
                    // [cond, tval, fval]
                    for v in ops.iter_mut().take(3) {
                        *v = remap_abs(*v, orig_m, delta);
                    }
                }
                CST_CODE_CE_EXTRACTELT => {
                    // [vec_ty, vec, idx_ty, idx]
                    if ops.len() >= 4 {
                        ops[1] = remap_abs(ops[1], orig_m, delta);
                        ops[3] = remap_abs(ops[3], orig_m, delta);
                    }
                }
                CST_CODE_CE_INSERTELT => {
                    // [vec, elt, idx_ty, idx]
                    if ops.len() >= 4 {
                        ops[0] = remap_abs(ops[0], orig_m, delta);
                        ops[1] = remap_abs(ops[1], orig_m, delta);
                        ops[3] = remap_abs(ops[3], orig_m, delta);
                    }
                }
                CST_CODE_CE_SHUFFLEVEC => {
                    // [v1, v2, mask]
                    for v in ops.iter_mut().take(3) {
                        *v = remap_abs(*v, orig_m, delta);
                    }
                }
                CST_CODE_CE_SHUFVEC_EX => {
                    // [opty, v1, v2, mask]
                    for v in ops.iter_mut().skip(1).take(3) {
                        *v = remap_abs(*v, orig_m, delta);
                    }
                }
                CST_CODE_CE_CMP => {
                    // [opty, lhs, rhs, pred]
                    if ops.len() >= 3 {
                        ops[1] = remap_abs(ops[1], orig_m, delta);
                        ops[2] = remap_abs(ops[2], orig_m, delta);
                    }
                }
                CST_CODE_CE_GEP | CST_CODE_CE_INBOUNDS_GEP => {
                    // If ops.len() is odd, ops[0] is explicit elem_ty, followed by pairs (ty, val).
                    let start = if ops.len() % 2 == 1 { 1 } else { 0 };
                    let mut i = start;
                    while i + 1 < ops.len() {
                        ops[i + 1] = remap_abs(ops[i + 1], orig_m, delta);
                        i += 2;
                    }
                }
                CST_CODE_CE_GEP_WITH_INRANGE_INDEX => {
                    // [elem_ty, flags, (ty, val)...]
                    let mut i = 2;
                    while i + 1 < ops.len() {
                        ops[i + 1] = remap_abs(ops[i + 1], orig_m, delta);
                        i += 2;
                    }
                }
                // Unrecognized constant record (e.g. blockaddress/inlineasm): bail safely.
                _ if code > CST_CODE_POISON => return None,
                _ => {}
            }
        }
        val_types.push(ValTy::Known(ty));
        out.push((code, ops));
    }
    Some(out)
}

/// Remap a single instruction record inside an existing `FUNCTION_BLOCK` when `module_val_size`
/// increases from `orig_m` to `orig_m + delta`, while also tracking SSA value types and
/// identifying `texture_buffer_1d` loads & target calls.
#[allow(clippy::too_many_arguments)]
fn process_fn_instruction(
    item_idx: usize,
    code: u64,
    ops: &mut Vec<u64>,
    cur_old: u64,
    orig_m: u64,
    delta: u64,
    tt: &TypeTable,
    val_types: &mut Vec<ValTy>,
    tbuf_intrinsics: &HashMap<u64, AirTbufOp>,
    tex_load_ptr: &mut HashMap<u64, (u64, u64)>,
    call_rewrites: &mut Vec<CallRewrite>,
    helper_map: Option<&HashMap<(AirTbufOp, u64), (u64, u64)>>,
) -> Option<()> {
    let advance_rel = |idx: &mut usize, ops: &mut [u64]| -> Option<(Option<u64>, ValTy)> {
        let raw = *ops.get(*idx)?;
        let (new_raw, fwd) = remap_rel(raw, cur_old, orig_m, delta);
        ops[*idx] = new_raw;
        *idx += 1;
        if fwd {
            let tid = *ops.get(*idx)?;
            *idx += 1;
            Some((None, ValTy::Known(tid)))
        } else {
            let v_old = back_vid(raw, cur_old)?;
            let vt = *val_types.get(v_old as usize)?;
            Some((Some(v_old), vt))
        }
    };

    match code {
        FUNC_CODE_DECLAREBLOCKS | FUNC_CODE_INST_UNREACHABLE | FUNC_CODE_DEBUG_LOC_AGAIN | FUNC_CODE_DEBUG_LOC | FUNC_CODE_INST_FENCE => {}

        FUNC_CODE_INST_RET => {
            if !ops.is_empty() {
                let mut i = 0;
                advance_rel(&mut i, ops)?;
            }
        }

        FUNC_CODE_INST_BR => {
            // [bb] or [bb_true, bb_false, cond_rel]
            if ops.len() >= 3 {
                let (nr, _) = remap_rel(ops[2], cur_old, orig_m, delta);
                ops[2] = nr;
            }
        }

        FUNC_CODE_INST_SWITCH => {
            // [opty, cond_rel, default_bb, (val_abs, bb)...]
            if ops.len() < 3 {
                return None;
            }
            let (nr, _) = remap_rel(ops[1], cur_old, orig_m, delta);
            ops[1] = nr;
            let mut i = 3;
            while i + 1 < ops.len() {
                ops[i] = remap_abs(ops[i], orig_m, delta);
                i += 2;
            }
        }

        FUNC_CODE_INST_INDIRECTBR => {
            // [opty, addr_rel, bb0, ...]
            if ops.len() < 2 {
                return None;
            }
            let (nr, _) = remap_rel(ops[1], cur_old, orig_m, delta);
            ops[1] = nr;
        }

        FUNC_CODE_INST_RESUME => {
            let mut i = 0;
            advance_rel(&mut i, ops)?;
        }

        FUNC_CODE_INST_BINOP => {
            // [lhs, (ty), rhs, opc, (flags)]
            let mut i = 0;
            let (_, vt0) = advance_rel(&mut i, ops)?;
            let r1 = *ops.get(i)?;
            ops[i] = remap_rel(r1, cur_old, orig_m, delta).0;
            val_types.push(vt0);
        }

        FUNC_CODE_INST_UNOP => {
            // [val, (ty), opc, (flags)]
            let mut i = 0;
            let (_, vt0) = advance_rel(&mut i, ops)?;
            val_types.push(vt0);
        }

        FUNC_CODE_INST_FREEZE => {
            let mut i = 0;
            let (_, vt0) = advance_rel(&mut i, ops)?;
            val_types.push(vt0);
        }

        FUNC_CODE_INST_CAST => {
            // [val, (ty), dst_ty, opc]
            let mut i = 0;
            advance_rel(&mut i, ops)?;
            let dst_ty = *ops.get(i)?;
            val_types.push(ValTy::Known(dst_ty));
        }

        FUNC_CODE_INST_GEP_OLD | FUNC_CODE_INST_INBOUNDS_GEP_OLD => {
            // [ptr, (ty), idx0, (ty), ...]
            let mut i = 0;
            let (_, ptr_vt) = advance_rel(&mut i, ops)?;
            while i < ops.len() {
                advance_rel(&mut i, ops)?;
            }
            val_types.push(tt.val_addrspace(ptr_vt).map_or(ValTy::Unknown, ValTy::AddrSpace));
        }

        FUNC_CODE_INST_GEP => {
            // [inbounds, elem_ty, ptr, (ty), idx0, (ty), ...]
            let mut i = 2;
            let (_, ptr_vt) = advance_rel(&mut i, ops)?;
            while i < ops.len() {
                advance_rel(&mut i, ops)?;
            }
            val_types.push(tt.val_addrspace(ptr_vt).map_or(ValTy::Unknown, ValTy::AddrSpace));
        }

        FUNC_CODE_INST_SELECT => {
            // [tval, (ty), fval, cond]
            let mut i = 0;
            let (_, vt0) = advance_rel(&mut i, ops)?;
            let r1 = *ops.get(i)?;
            ops[i] = remap_rel(r1, cur_old, orig_m, delta).0;
            i += 1;
            let r2 = *ops.get(i)?;
            ops[i] = remap_rel(r2, cur_old, orig_m, delta).0;
            val_types.push(vt0);
        }

        FUNC_CODE_INST_VSELECT => {
            // [tval, (ty), fval, cond, (cond_ty)]
            let mut i = 0;
            let (_, vt0) = advance_rel(&mut i, ops)?;
            let r1 = *ops.get(i)?;
            ops[i] = remap_rel(r1, cur_old, orig_m, delta).0;
            i += 1;
            advance_rel(&mut i, ops)?;
            val_types.push(vt0);
        }

        FUNC_CODE_INST_EXTRACTELT => {
            // [vec, (ty), idx, (idx_ty)]
            let mut i = 0;
            let (_, vec_vt) = advance_rel(&mut i, ops)?;
            advance_rel(&mut i, ops)?;
            let elt = match vec_vt {
                ValTy::Known(tid) => match tt.get(tid) {
                    Some((TYPE_CODE_VECTOR, rops)) => rops.get(1).map_or(ValTy::Unknown, |&e| ValTy::Known(e)),
                    _ => ValTy::Unknown,
                },
                _ => ValTy::Unknown,
            };
            val_types.push(elt);
        }

        FUNC_CODE_INST_INSERTELT => {
            // [vec, (ty), elt, idx, (idx_ty)]
            let mut i = 0;
            let (_, vec_vt) = advance_rel(&mut i, ops)?;
            let re = *ops.get(i)?;
            ops[i] = remap_rel(re, cur_old, orig_m, delta).0;
            i += 1;
            advance_rel(&mut i, ops)?;
            val_types.push(vec_vt);
        }

        FUNC_CODE_INST_SHUFFLEVEC => {
            // [v1, (ty), v2, mask, (mask_ty)]
            let mut i = 0;
            advance_rel(&mut i, ops)?;
            let r2 = *ops.get(i)?;
            ops[i] = remap_rel(r2, cur_old, orig_m, delta).0;
            i += 1;
            advance_rel(&mut i, ops)?;
            val_types.push(ValTy::Unknown);
        }

        FUNC_CODE_INST_CMP | FUNC_CODE_INST_CMP2 => {
            // [lhs, (ty), rhs, pred, (fmf)]
            let mut i = 0;
            advance_rel(&mut i, ops)?;
            let r2 = *ops.get(i)?;
            ops[i] = remap_rel(r2, cur_old, orig_m, delta).0;
            val_types.push(ValTy::Unknown);
        }

        FUNC_CODE_INST_PHI => {
            // [ty, svbr(cur-v0), bb0, svbr(cur-v1), bb1, ...]
            let ty = *ops.first()?;
            if delta != 0 {
                let mut i = 1;
                while i + 1 < ops.len() {
                    let diff = decode_svbr(ops[i]);
                    let v_old = (cur_old as i64) - diff;
                    if v_old >= 0 && (v_old as u64) < orig_m {
                        ops[i] = encode_svbr(diff + delta as i64);
                    }
                    i += 2;
                }
            }
            val_types.push(ValTy::Known(ty));
        }

        FUNC_CODE_INST_ALLOCA => {
            // [ty, size_ty, size_abs, align_flags]
            if ops.len() != 4 {
                return None;
            }
            ops[2] = remap_abs(ops[2], orig_m, delta);
            let ty = ops[0];
            let explicit = (ops[3] & (1u64 << 6)) != 0;
            val_types.push(if explicit { ValTy::Ptr(ty, 0) } else { ValTy::Known(ty) });
        }

        FUNC_CODE_INST_LOAD | FUNC_CODE_INST_LOADATOMIC => {
            // [ptr, (ptr_ty), (explicit_loaded_ty), align, vol, (ord, synch)]
            let mut i = 0;
            let (ptr_vid_opt, ptr_vt) = advance_rel(&mut i, ops)?;
            let explicit_loaded = if code == FUNC_CODE_INST_LOAD && ops.len() == i + 3 {
                Some(ops[i])
            } else if code == FUNC_CODE_INST_LOADATOMIC && ops.len() == i + 5 {
                Some(ops[i])
            } else {
                None
            };
            let loaded_vt = if let Some(lt) = explicit_loaded {
                ValTy::Known(lt)
            } else {
                match ptr_vt {
                    ValTy::Ptr(t, _) => ValTy::Known(t),
                    ValTy::Known(tid) => tt
                        .pointee_and_addrspace(tid)
                        .map_or(ValTy::Unknown, |(p, _)| ValTy::Known(p)),
                    _ => ValTy::Unknown,
                }
            };
            // Track `load %struct._texture_buffer_1d_t addrspace(1)*, ... addrspace(2)* %ptr`
            if let (Some(ptr_vid), ValTy::Known(loaded_tid)) = (ptr_vid_opt, loaded_vt) {
                if let Some((_, 1)) = tt.pointee_and_addrspace(loaded_tid) {
                    if tt.val_addrspace(ptr_vt) == Some(2) {
                        tex_load_ptr.insert(cur_old, (ptr_vid, loaded_tid));
                    }
                }
            }
            val_types.push(loaded_vt);
        }

        FUNC_CODE_INST_STORE_OLD => {
            // [ptr, (ty), val, align, vol]
            let mut i = 0;
            advance_rel(&mut i, ops)?;
            let rv = *ops.get(i)?;
            ops[i] = remap_rel(rv, cur_old, orig_m, delta).0;
        }

        FUNC_CODE_INST_STORE | FUNC_CODE_INST_STOREATOMIC => {
            // [ptr, (ty), val, (val_ty), align, vol, (ord, synch)]
            let mut i = 0;
            advance_rel(&mut i, ops)?;
            advance_rel(&mut i, ops)?;
        }

        FUNC_CODE_INST_STOREATOMIC_OLD => {
            // [ptr, (ty), val, align, vol, ord, synch]
            let mut i = 0;
            advance_rel(&mut i, ops)?;
            let rv = *ops.get(i)?;
            ops[i] = remap_rel(rv, cur_old, orig_m, delta).0;
        }

        FUNC_CODE_INST_EXTRACTVAL => {
            // [agg, (ty), idx0, ...]
            let mut i = 0;
            let (_, agg_vt) = advance_rel(&mut i, ops)?;
            let mut cur = match agg_vt {
                ValTy::Known(tid) => Some(tid),
                _ => None,
            };
            for &field in ops.get(i..).unwrap_or(&[]) {
                let Some(tid) = cur else {
                    break;
                };
                cur = match tt.get(tid) {
                    Some((TYPE_CODE_STRUCT_ANON | TYPE_CODE_STRUCT_NAMED, rops)) => {
                        rops.get(1 + field as usize).copied()
                    }
                    Some((TYPE_CODE_ARRAY, rops)) => rops.get(1).copied(),
                    _ => None,
                };
            }
            val_types.push(cur.map_or(ValTy::Unknown, ValTy::Known));
        }

        FUNC_CODE_INST_INSERTVAL => {
            // [agg, (ty), val, (val_ty), idx0, ...]
            let mut i = 0;
            let (_, agg_vt) = advance_rel(&mut i, ops)?;
            advance_rel(&mut i, ops)?;
            val_types.push(agg_vt);
        }

        FUNC_CODE_INST_ATOMICRMW_OLD | FUNC_CODE_INST_ATOMICRMW => {
            // [ptr, (ty), val, (val_ty?), op, vol, ord, synch, (align)]
            let mut i = 0;
            advance_rel(&mut i, ops)?;
            let rv = *ops.get(i)?;
            ops[i] = remap_rel(rv, cur_old, orig_m, delta).0;
            val_types.push(ValTy::Unknown);
        }

        FUNC_CODE_INST_CMPXCHG_OLD | FUNC_CODE_INST_CMPXCHG => {
            // [ptr, (ty), cmp, (cmp_ty?), new, vol, succ, synch, fail, weak, (align)]
            let mut i = 0;
            advance_rel(&mut i, ops)?;
            if code == FUNC_CODE_INST_CMPXCHG {
                advance_rel(&mut i, ops)?;
            } else {
                let rc = *ops.get(i)?;
                ops[i] = remap_rel(rc, cur_old, orig_m, delta).0;
                i += 1;
            }
            let rn = *ops.get(i)?;
            ops[i] = remap_rel(rn, cur_old, orig_m, delta).0;
            val_types.push(ValTy::Unknown);
        }

        FUNC_CODE_INST_CALL => {
            // [paramattr, ccinfo, (fmf if bit 17), (fnty if bit 15), callee, (callee_ty), args...]
            let ccinfo = *ops.get(1)?;
            let mut i = 2usize;
            if ccinfo & (1 << 17) != 0 {
                // Fast-math flags word (LLVM 7+ / AIR 2.9: CALL_FMF = bit 17)
                i += 1;
            }
            let fnty_idx = if ccinfo & (1 << 15) != 0 {
                let idx = i;
                i += 1;
                Some(idx)
            } else {
                None
            };
            let callee_idx = i;
            let (callee_vid_opt, callee_vt) = advance_rel(&mut i, ops)?;
            let fn_ty = if let Some(fi) = fnty_idx {
                ops[fi]
            } else {
                match callee_vt {
                    ValTy::Known(tid) => tid,
                    _ => return None,
                }
            };
            let (retty, _) = tt.get_fn_sig(fn_ty)?;

            let arg0_idx = i;
            let mut arg0_vid_opt = None;
            let mut first = true;
            while i < ops.len() {
                let (v, _) = advance_rel(&mut i, ops)?;
                if first {
                    arg0_vid_opt = v;
                    first = false;
                }
            }

            // Check if this call targets one of our `texture_buffer_1d` intrinsics with a tracked `arg0`.
            if let (Some(callee_vid), Some(arg0_vid)) = (callee_vid_opt, arg0_vid_opt) {
                if let Some(&op) = tbuf_intrinsics.get(&callee_vid) {
                    if let Some(&(ptr_vid, tex_tid)) = tex_load_ptr.get(&arg0_vid) {
                        if let Some(hmap) = helper_map {
                            if let Some(&(helper_vid, helper_fnty)) = hmap.get(&(op, tex_tid)) {
                                // Zero-insertion in-place rewrite:
                                // - clear caller paramattr (drops intrinsic argmemonly/readonly)
                                //   and tail-call markers
                                // - callee -> helper_vid (in module range `[orig_m .. orig_m + delta)`)
                                // - fnty   -> helper_fnty (if explicit)
                                // - arg0   -> ptr_vid (local value shifted by `+delta`, cur_new = cur_old + delta)
                                let cur_new = cur_old + delta;
                                ops[0] = 0;
                                ops[1] &= !(1 | (1 << 14));
                                ops[callee_idx] = cur_new - helper_vid;
                                if let Some(fi) = fnty_idx {
                                    ops[fi] = helper_fnty;
                                }
                                ops[arg0_idx] = cur_old - ptr_vid;
                            }
                        } else {
                            call_rewrites.push(CallRewrite {
                                item_idx,
                                op,
                                ptr_vid,
                                tex_tid,
                                orig_callee_vid: callee_vid,
                            });
                        }
                    }
                }
            }

            if tt.get(retty)?.0 != TYPE_CODE_VOID {
                val_types.push(ValTy::Known(retty));
            }
        }

        // Unsupported instruction opcodes (INVOKE/VAARG/LANDINGPAD): bail cleanly.
        FUNC_CODE_INST_INVOKE
        | FUNC_CODE_INST_VAARG
        | FUNC_CODE_INST_LANDINGPAD_OLD
        | FUNC_CODE_INST_LANDINGPAD
        | _ => return None,
    }
    Some(())
}

// ---------------------------------------------------------------------------
// Clean structured LLVM Bitcode function builder for our internal helpers
// ---------------------------------------------------------------------------

struct AirFnState {
    consts: Vec<(u64, u64, Vec<u64>)>, // (ty_id, cst_code, ops)
    const_map: HashMap<(u64, u64, Vec<u64>), u64>,
    blocks: Vec<Vec<(Option<u64>, u64, Vec<u64>)>>,
    cur_bb: usize,
    cur_vid: u64,
}

struct AirFnBuilder {
    base_vid: u64,
    num_params: u64,
    st: RefCell<AirFnState>,
    t: CommonTypes,
}

impl AirFnBuilder {
    fn new(module_val_size: u64, num_params: u64, t: CommonTypes) -> Self {
        Self {
            base_vid: module_val_size,
            num_params,
            st: RefCell::new(AirFnState {
                consts: Vec::new(),
                const_map: HashMap::new(),
                blocks: Vec::new(),
                cur_bb: 0,
                cur_vid: 0,
            }),
            t,
        }
    }

    const CONST_TAG: u64 = 1u64 << 60;
    const PARAM_TAG: u64 = 1u64 << 61;
    const MOD_TAG: u64 = 1u64 << 62;

    fn param(&self, i: u64) -> u64 {
        Self::PARAM_TAG | i
    }
    fn mod_val(&self, vid: u64) -> u64 {
        Self::MOD_TAG | vid
    }

    fn intern_const(&self, ty: u64, code: u64, ops: Vec<u64>) -> u64 {
        let mut st = self.st.borrow_mut();
        let key = (ty, code, ops.clone());
        if let Some(&idx) = st.const_map.get(&key) {
            return Self::CONST_TAG | idx;
        }
        let idx = st.consts.len() as u64;
        st.consts.push((ty, code, ops));
        st.const_map.insert(key, idx);
        Self::CONST_TAG | idx
    }

    fn c_i32(&self, v: i32) -> u64 {
        let ty = self.t.i32;
        if v == 0 {
            self.intern_const(ty, CST_CODE_NULL, vec![])
        } else {
            self.intern_const(ty, CST_CODE_INTEGER, vec![encode_svbr(v as i64)])
        }
    }
    fn c_u32(&self, v: u32) -> u64 {
        self.c_i32(v as i32)
    }
    fn c_i64(&self, v: i64) -> u64 {
        let ty = self.t.i64;
        if v == 0 {
            self.intern_const(ty, CST_CODE_NULL, vec![])
        } else {
            self.intern_const(ty, CST_CODE_INTEGER, vec![encode_svbr(v)])
        }
    }
    fn c_i8(&self, v: i8) -> u64 {
        let ty = self.t.i8;
        if v == 0 {
            self.intern_const(ty, CST_CODE_NULL, vec![])
        } else {
            self.intern_const(ty, CST_CODE_INTEGER, vec![encode_svbr(v as i64)])
        }
    }
    fn c_i1(&self, v: bool) -> u64 {
        let ty = self.t.i1;
        if !v {
            self.intern_const(ty, CST_CODE_NULL, vec![])
        } else {
            self.intern_const(ty, CST_CODE_INTEGER, vec![encode_svbr(1)])
        }
    }
    fn c_f32(&self, v: f32) -> u64 {
        let ty = self.t.f32;
        if v.to_bits() == 0 {
            self.intern_const(ty, CST_CODE_NULL, vec![])
        } else {
            self.intern_const(ty, CST_CODE_FLOAT, vec![v.to_bits() as u64])
        }
    }
    fn c_null(&self, ty: u64) -> u64 {
        self.intern_const(ty, CST_CODE_NULL, vec![])
    }
    fn c_undef(&self, ty: u64) -> u64 {
        self.intern_const(ty, CST_CODE_UNDEF, vec![])
    }

    fn new_bb(&self) -> usize {
        let mut st = self.st.borrow_mut();
        let id = st.blocks.len();
        st.blocks.push(Vec::new());
        id
    }
    fn set_bb(&self, bb: usize) {
        self.st.borrow_mut().cur_bb = bb;
    }
    fn cur_bb(&self) -> usize {
        self.st.borrow().cur_bb
    }

    fn emit_val(&self, code: u64, ops: Vec<u64>) -> u64 {
        let mut st = self.st.borrow_mut();
        let id = st.cur_vid;
        st.cur_vid += 1;
        let bb = st.cur_bb;
        st.blocks[bb].push((Some(id), code, ops));
        id
    }
    fn emit_void(&self, code: u64, ops: Vec<u64>) {
        let mut st = self.st.borrow_mut();
        let bb = st.cur_bb;
        st.blocks[bb].push((None, code, ops));
    }

    fn bitcast(&self, val: u64, dst_ty: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CAST, vec![val, dst_ty, CAST_BITCAST])
    }
    fn trunc(&self, val: u64, dst_ty: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CAST, vec![val, dst_ty, CAST_TRUNC])
    }
    fn zext(&self, val: u64, dst_ty: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CAST, vec![val, dst_ty, CAST_ZEXT])
    }
    fn sext(&self, val: u64, dst_ty: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CAST, vec![val, dst_ty, CAST_SEXT])
    }
    fn uitofp(&self, val: u64, dst_ty: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CAST, vec![val, dst_ty, CAST_UITOFP])
    }
    fn sitofp(&self, val: u64, dst_ty: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CAST, vec![val, dst_ty, CAST_SITOFP])
    }
    fn fptoui(&self, val: u64, dst_ty: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CAST, vec![val, dst_ty, CAST_FPTOUI])
    }
    fn fptosi(&self, val: u64, dst_ty: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CAST, vec![val, dst_ty, CAST_FPTOSI])
    }
    fn fpext(&self, val: u64, dst_ty: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CAST, vec![val, dst_ty, CAST_FPEXT])
    }
    fn gep1(&self, elem_ty: u64, ptr: u64, idx: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_GEP, vec![1, elem_ty, ptr, idx])
    }
    fn load(&self, ptr: u64, loaded_ty: u64, align_log2_plus1: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_LOAD, vec![ptr, loaded_ty, align_log2_plus1, 0])
    }
    fn store(&self, ptr: u64, val: u64, align_log2_plus1: u64) {
        self.emit_void(FUNC_CODE_INST_STORE, vec![ptr, val, align_log2_plus1, 0])
    }
    fn binop(&self, lhs: u64, rhs: u64, opc: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_BINOP, vec![lhs, rhs, opc])
    }
    fn cmp(&self, lhs: u64, rhs: u64, pred: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_CMP2, vec![lhs, rhs, pred])
    }
    fn select(&self, cond: u64, tval: u64, fval: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_SELECT, vec![tval, fval, cond])
    }
    fn insertelt(&self, vec_v: u64, elt: u64, idx: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_INSERTELT, vec![vec_v, elt, idx])
    }
    fn extractelt(&self, vec_v: u64, idx: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_EXTRACTELT, vec![vec_v, idx])
    }
    fn insertval(&self, agg: u64, val: u64, field: u64) -> u64 {
        self.emit_val(FUNC_CODE_INST_INSERTVAL, vec![agg, val, field])
    }
    fn br(&self, dst_bb: usize) {
        self.emit_void(FUNC_CODE_INST_BR, vec![dst_bb as u64]);
    }
    fn cond_br(&self, cond: u64, t_bb: usize, f_bb: usize) {
        self.emit_void(FUNC_CODE_INST_BR, vec![t_bb as u64, f_bb as u64, cond]);
    }
    fn phi(&self, ty: u64, incoming: &[(u64, usize)]) -> u64 {
        let mut ops = Vec::with_capacity(1 + incoming.len() * 2);
        ops.push(ty);
        for &(val, bb) in incoming {
            ops.push(val);
            ops.push(bb as u64);
        }
        self.emit_val(FUNC_CODE_INST_PHI, ops)
    }
    fn switch(&self, opty: u64, cond: u64, default_bb: usize, cases: &[(u64, usize)]) {
        let mut ops = Vec::with_capacity(3 + cases.len() * 2);
        ops.push(opty);
        ops.push(cond);
        ops.push(default_bb as u64);
        for &(val_const, bb) in cases {
            ops.push(val_const);
            ops.push(bb as u64);
        }
        self.emit_void(FUNC_CODE_INST_SWITCH, ops);
    }
    fn ret_val(&self, val: u64) {
        self.emit_void(FUNC_CODE_INST_RET, vec![val]);
    }
    fn ret_void(&self) {
        self.emit_void(FUNC_CODE_INST_RET, vec![]);
    }

    fn emit_call_val(&self, fnty: u64, callee_mod_vid: u64, args: &[u64]) -> u64 {
        let mut ops = Vec::with_capacity(4 + args.len());
        ops.push(0);
        ops.push(1 << 15);
        ops.push(fnty);
        ops.push(self.mod_val(callee_mod_vid));
        ops.extend_from_slice(args);
        self.emit_val(0x1001, ops)
    }
    fn emit_call_void(&self, fnty: u64, callee_mod_vid: u64, args: &[u64]) {
        let mut ops = Vec::with_capacity(4 + args.len());
        ops.push(0);
        ops.push(1 << 15);
        ops.push(fnty);
        ops.push(self.mod_val(callee_mod_vid));
        ops.extend_from_slice(args);
        self.emit_void(0x1002, ops);
    }

    fn make_v4i32(&self, x: u64, y: u64, z: u64, w: u64) -> u64 {
        let u = self.c_undef(self.t.v4i32);
        let v0 = self.insertelt(u, x, self.c_i32(0));
        let v1 = self.insertelt(v0, y, self.c_i32(1));
        let v2 = self.insertelt(v1, z, self.c_i32(2));
        self.insertelt(v2, w, self.c_i32(3))
    }

    fn make_v4f32(&self, x: u64, y: u64, z: u64, w: u64) -> u64 {
        let u = self.c_undef(self.t.v4f32);
        let v0 = self.insertelt(u, x, self.c_i32(0));
        let v1 = self.insertelt(v0, y, self.c_i32(1));
        let v2 = self.insertelt(v1, z, self.c_i32(2));
        self.insertelt(v2, w, self.c_i32(3))
    }

    fn pack_read_ret(&self, ret_struct_ty: u64, vec_val: u64) -> u64 {
        let u = self.c_undef(ret_struct_ty);
        let s0 = self.insertval(u, vec_val, 0);
        self.insertval(s0, self.c_i8(1), 1)
    }

    fn apply_swizzle(&self, vec_val: u64, swz: u64, is_float: bool) -> u64 {
        let r = self.extractelt(vec_val, self.c_i32(0));
        let g = self.extractelt(vec_val, self.c_i32(1));
        let b = self.extractelt(vec_val, self.c_i32(2));
        let a = self.extractelt(vec_val, self.c_i32(3));
        let z_val = if is_float { self.c_f32(0.0) } else { self.c_i32(0) };
        let o_val = if is_float { self.c_f32(1.0) } else { self.c_i32(1) };
        let mask7 = self.c_u32(7);
        let mut outs = [0u64; 4];
        for ch in 0..4u32 {
            let sel = if ch == 0 {
                self.binop(swz, mask7, BINOP_AND)
            } else {
                let s = self.binop(swz, self.c_u32(ch * 3), BINOP_LSHR);
                self.binop(s, mask7, BINOP_AND)
            };
            let eq0 = self.cmp(sel, self.c_u32(0), ICMP_EQ);
            let eq1 = self.cmp(sel, self.c_u32(1), ICMP_EQ);
            let eq2 = self.cmp(sel, self.c_u32(2), ICMP_EQ);
            let eq3 = self.cmp(sel, self.c_u32(3), ICMP_EQ);
            let eq4 = self.cmp(sel, self.c_u32(4), ICMP_EQ);
            let v = self.select(eq4, z_val, o_val);
            let v = self.select(eq3, a, v);
            let v = self.select(eq2, b, v);
            let v = self.select(eq1, g, v);
            outs[ch as usize] = self.select(eq0, r, v);
        }
        if is_float {
            self.make_v4f32(outs[0], outs[1], outs[2], outs[3])
        } else {
            self.make_v4i32(outs[0], outs[1], outs[2], outs[3])
        }
    }

    fn finish(self, w: &mut W, mw: u32) -> usize {
        let st = self.st.into_inner();
        let param_base = self.base_vid;
        let const_base = param_base + self.num_params;
        let inst_base = const_base + st.consts.len() as u64;

        // Assign real emission-order value IDs so building blocks out-of-order (e.g. `oob_bb`)
        // never produces out-of-order relative operands.
        let mut vid_map = vec![0u64; st.cur_vid as usize];
        let mut assign_abs = inst_base;
        for bb in &st.blocks {
            for &(opt_lid, _, _) in bb {
                if let Some(lid) = opt_lid {
                    vid_map[lid as usize] = assign_abs;
                    assign_abs += 1;
                }
            }
        }

        let resolve_abs = |tagged: u64| -> u64 {
            if (tagged & Self::MOD_TAG) != 0 {
                tagged & !Self::MOD_TAG
            } else if (tagged & Self::PARAM_TAG) != 0 {
                param_base + (tagged & !Self::PARAM_TAG)
            } else if (tagged & Self::CONST_TAG) != 0 {
                const_base + (tagged & !Self::CONST_TAG)
            } else {
                vid_map[tagged as usize]
            }
        };

        if !w.bit.is_multiple_of(32) {
            let c_at = w.enter(mw, CONSTANTS_BLOCK, 4);
            w.end(4, c_at);
        }
        let enter_word = w.out.len() / 4;
        let f_at = w.enter(mw, FUNCTION_BLOCK, 4);
        w.unabbrev(4, FUNC_CODE_DECLAREBLOCKS, &[st.blocks.len() as u64]);

        if !st.consts.is_empty() {
            let c_at = w.enter(4, CONSTANTS_BLOCK, 4);
            let mut cur_ty = u64::MAX;
            for &(ty, code, ref ops) in &st.consts {
                if ty != cur_ty {
                    w.unabbrev(4, CST_CODE_SETTYPE, &[ty]);
                    cur_ty = ty;
                }
                w.unabbrev(4, code, ops);
            }
            w.end(4, c_at);
        }

        let mut cur_abs = inst_base;
        for bb in &st.blocks {
            for &(_, code, ref ops) in bb {
                let mut r_ops = ops.clone();
                let rel = |tagged: u64, cur: u64| -> u64 { cur - resolve_abs(tagged) };
                match code {
                    FUNC_CODE_INST_CAST => {
                        r_ops[0] = rel(ops[0], cur_abs);
                        w.unabbrev(4, code, &r_ops);
                        cur_abs += 1;
                    }
                    FUNC_CODE_INST_GEP => {
                        for k in 2..ops.len() {
                            r_ops[k] = rel(ops[k], cur_abs);
                        }
                        w.unabbrev(4, code, &r_ops);
                        cur_abs += 1;
                    }
                    FUNC_CODE_INST_LOAD => {
                        r_ops[0] = rel(ops[0], cur_abs);
                        w.unabbrev(4, code, &r_ops);
                        cur_abs += 1;
                    }
                    FUNC_CODE_INST_STORE => {
                        r_ops[0] = rel(ops[0], cur_abs);
                        r_ops[1] = rel(ops[1], cur_abs);
                        w.unabbrev(4, code, &r_ops);
                    }
                    FUNC_CODE_INST_BINOP | FUNC_CODE_INST_CMP2 => {
                        r_ops[0] = rel(ops[0], cur_abs);
                        r_ops[1] = rel(ops[1], cur_abs);
                        w.unabbrev(4, code, &r_ops);
                        cur_abs += 1;
                    }
                    FUNC_CODE_INST_SELECT => {
                        r_ops[0] = rel(ops[0], cur_abs);
                        r_ops[1] = rel(ops[1], cur_abs);
                        r_ops[2] = rel(ops[2], cur_abs);
                        w.unabbrev(4, code, &r_ops);
                        cur_abs += 1;
                    }
                    FUNC_CODE_INST_INSERTELT => {
                        r_ops[0] = rel(ops[0], cur_abs);
                        r_ops[1] = rel(ops[1], cur_abs);
                        r_ops[2] = rel(ops[2], cur_abs);
                        w.unabbrev(4, code, &r_ops);
                        cur_abs += 1;
                    }
                    FUNC_CODE_INST_EXTRACTELT => {
                        r_ops[0] = rel(ops[0], cur_abs);
                        r_ops[1] = rel(ops[1], cur_abs);
                        w.unabbrev(4, code, &r_ops);
                        cur_abs += 1;
                    }
                    FUNC_CODE_INST_INSERTVAL => {
                        r_ops[0] = rel(ops[0], cur_abs);
                        r_ops[1] = rel(ops[1], cur_abs);
                        w.unabbrev(4, code, &r_ops);
                        cur_abs += 1;
                    }
                    FUNC_CODE_INST_BR => {
                        if ops.len() == 3 {
                            r_ops[2] = rel(ops[2], cur_abs);
                        }
                        w.unabbrev(4, code, &r_ops);
                    }
                    FUNC_CODE_INST_PHI => {
                        let mut k = 1;
                        while k + 1 < ops.len() {
                            let val_abs = resolve_abs(ops[k]);
                            r_ops[k] = encode_svbr((cur_abs as i64) - (val_abs as i64));
                            k += 2;
                        }
                        w.unabbrev(4, code, &r_ops);
                        cur_abs += 1;
                    }
                    FUNC_CODE_INST_SWITCH => {
                        r_ops[1] = rel(ops[1], cur_abs);
                        let mut k = 3;
                        while k + 1 < ops.len() {
                            r_ops[k] = resolve_abs(ops[k]);
                            k += 2;
                        }
                        w.unabbrev(4, code, &r_ops);
                    }
                    FUNC_CODE_INST_RET => {
                        if !ops.is_empty() {
                            r_ops[0] = rel(ops[0], cur_abs);
                        }
                        w.unabbrev(4, code, &r_ops);
                    }
                    0x1001 => {
                        for k in 3..ops.len() {
                            r_ops[k] = rel(ops[k], cur_abs);
                        }
                        w.unabbrev(4, FUNC_CODE_INST_CALL, &r_ops);
                        cur_abs += 1;
                    }
                    0x1002 => {
                        for k in 3..ops.len() {
                            r_ops[k] = rel(ops[k], cur_abs);
                        }
                        w.unabbrev(4, FUNC_CODE_INST_CALL, &r_ops);
                    }
                    _ => unreachable!("unexpected builder opcode {code}"),
                }
            }
        }
        w.end(4, f_at);
        enter_word
    }
}

// ---------------------------------------------------------------------------
// Software format decode/encode helpers emitted into AIR bitcode
// ---------------------------------------------------------------------------

/// Clamp `f` to `[lo, hi]` with NaN -> `0.0` (matches D3D12 UNORM/SNORM conversion spec).
fn clamp_nan_to_zero(b: &AirFnBuilder, f: u64, lo: f32, hi: f32) -> u64 {
    let clo = b.c_f32(lo);
    let chi = b.c_f32(hi);
    let cz = b.c_f32(0.0);
    // `fcmp ogt f, lo` is false for NaN, so NaN maps to `cz` (0.0) when lo <= 0.
    let gt_lo = b.cmp(f, clo, FCMP_OGT);
    let is_nan_or_le_lo = b.cmp(f, clo, FCMP_OLE);
    let c1 = b.select(gt_lo, f, b.select(is_nan_or_le_lo, clo, cz));
    let lt_hi = b.cmp(c1, chi, FCMP_OLT);
    b.select(lt_hi, c1, chi)
}

fn f32_to_unorm(b: &AirFnBuilder, f: u64, scale: f32) -> u64 {
    let c = clamp_nan_to_zero(b, f, 0.0, 1.0);
    let sc = b.c_f32(scale);
    let half = b.c_f32(0.5);
    let scaled = b.binop(c, sc, BINOP_MUL);
    let rounded = b.binop(scaled, half, BINOP_ADD);
    b.fptoui(rounded, b.t.i32)
}

fn f32_to_snorm(b: &AirFnBuilder, f: u64, scale: f32) -> u64 {
    let c = clamp_nan_to_zero(b, f, -1.0, 1.0);
    let sc = b.c_f32(scale);
    let scaled = b.binop(c, sc, BINOP_MUL);
    let pos_half = b.c_f32(0.5);
    let neg_half = b.c_f32(-0.5);
    let cz = b.c_f32(0.0);
    let ge0 = b.cmp(scaled, cz, FCMP_OGE);
    let bias = b.select(ge0, pos_half, neg_half);
    let rounded = b.binop(scaled, bias, BINOP_ADD);
    b.fptosi(rounded, b.t.i32)
}

fn snorm_to_f32(b: &AirFnBuilder, s_i32: u64, inv_scale: f32) -> u64 {
    let ff = b.sitofp(s_i32, b.t.f32);
    let inv = b.c_f32(inv_scale);
    let v = b.binop(ff, inv, BINOP_MUL);
    let m1 = b.c_f32(-1.0);
    let gt = b.cmp(v, m1, FCMP_OGT);
    b.select(gt, v, m1)
}

fn unorm_to_f32(b: &AirFnBuilder, u_i32: u64, inv_scale: f32) -> u64 {
    let ff = b.uitofp(u_i32, b.t.f32);
    let inv = b.c_f32(inv_scale);
    b.binop(ff, inv, BINOP_MUL)
}

/// sRGB UNORM8 byte (`0..=255`) -> linear float per Direct3D 11/12 conversion rules:
/// - Exact endpoints: `0 -> 0.0f32` and `255 -> 1.0f32`.
/// - Exact linear segment for bytes `0..=10` (`x <= 0.04045`): `(byte / 255.0) / 12.92`.
/// - Weighted degree-6 polynomial for bytes `11..=254` with max inverse-sRGB error
///   `< 0.009` 8-bit units across all 256 byte values (well under D3D's `0.5` tolerance).
fn srgb_byte_to_linear(b: &AirFnBuilder, u_byte: u64) -> u64 {
    let c = unorm_to_f32(b, u_byte, 1.0 / 255.0);
    let lin = b.binop(c, b.c_f32(1.0 / 12.92), BINOP_MUL);
    let a6 = b.c_f32(-0.077_775_12);
    let a5 = b.c_f32(0.293_214_5);
    let a4 = b.c_f32(-0.506_673_93);
    let a3 = b.c_f32(0.753_604_1);
    let a2 = b.c_f32(0.502_673_27);
    let a1 = b.c_f32(0.034_023_594);
    let a0 = b.c_f32(0.000_887_486_3);
    let p = b.binop(a6, c, BINOP_MUL);
    let p = b.binop(p, a5, BINOP_ADD);
    let p = b.binop(p, c, BINOP_MUL);
    let p = b.binop(p, a4, BINOP_ADD);
    let p = b.binop(p, c, BINOP_MUL);
    let p = b.binop(p, a3, BINOP_ADD);
    let p = b.binop(p, c, BINOP_MUL);
    let p = b.binop(p, a2, BINOP_ADD);
    let p = b.binop(p, c, BINOP_MUL);
    let p = b.binop(p, a1, BINOP_ADD);
    let p = b.binop(p, c, BINOP_MUL);
    let p = b.binop(p, a0, BINOP_ADD);
    let is_lin = b.cmp(u_byte, b.c_u32(10), ICMP_ULE);
    let v = b.select(is_lin, lin, p);
    let is_max = b.cmp(u_byte, b.c_u32(255), ICMP_EQ);
    b.select(is_max, b.c_f32(1.0), v)
}

/// Decode unsigned 11-bit (`mbits=6`) or 10-bit (`mbits=5`) IEEE float to `f32` (exact for
/// zero, subnormals, normals, inf, and NaN).
fn unpack_ufloat_to_f32(b: &AirFnBuilder, bits: u64, mbits: u32) -> u64 {
    let m_shift = b.c_u32(mbits);
    let exp = b.binop(bits, m_shift, BINOP_LSHR);
    let exp = b.binop(exp, b.c_u32(31), BINOP_AND);
    let mant = b.binop(bits, b.c_u32((1u32 << mbits) - 1), BINOP_AND);
    // Normal / Inf / NaN path:
    let is_inf = b.cmp(exp, b.c_u32(31), ICMP_EQ);
    let e_norm = b.binop(exp, b.c_u32(112), BINOP_ADD);
    let e_f32 = b.select(is_inf, b.c_u32(255), e_norm);
    let e_sh = b.binop(e_f32, b.c_u32(23), BINOP_SHL);
    let m_sh = b.binop(mant, b.c_u32(23 - mbits), BINOP_SHL);
    let norm_bits = b.binop(e_sh, m_sh, BINOP_OR);
    let norm_f = b.bitcast(norm_bits, b.t.f32);
    // Subnormal / Zero path (`exp == 0`): `float(mant) * 2^(-14 - mbits)`
    let sub_scale = b.c_f32(f32::from_bits(((127 - 14 - mbits) as u32) << 23));
    let sub_f = b.binop(b.uitofp(mant, b.t.f32), sub_scale, BINOP_MUL);
    let is_exp0 = b.cmp(exp, b.c_u32(0), ICMP_EQ);
    b.select(is_exp0, sub_f, norm_f)
}

/// Bit-exact Direct3D round-toward-zero (RTZ) `f32 -> f16` encoder (returns IEEE binary16 bits
/// in the low 16 bits of `i32`):
/// - Truncates mantissa bits toward zero (including subnormals).
/// - Clamps finite overflow (`|f| >= 65536.0`) to max finite `±65504.0` (`sign | 0x7bff`).
/// - Preserves `±0.0`, `±Inf`, and quiet NaN.
fn f32_to_f16_rtz(b: &AirFnBuilder, f: u64) -> u64 {
    let bits = b.bitcast(f, b.t.i32);
    let sign = b.binop(b.binop(bits, b.c_u32(16), BINOP_LSHR), b.c_u32(0x8000), BINOP_AND);
    let abs_bits = b.binop(bits, b.c_u32(0x7fff_ffff), BINOP_AND);
    let exp = b.binop(abs_bits, b.c_u32(23), BINOP_LSHR);
    let man = b.binop(abs_bits, b.c_u32(0x007f_ffff), BINOP_AND);

    // Normal: exp in [113, 142] -> ((exp - 112) << 10) | (man >> 13)
    let e_norm = b.binop(b.binop(exp, b.c_u32(112), BINOP_SUB), b.c_u32(10), BINOP_SHL);
    let m_norm = b.binop(man, b.c_u32(13), BINOP_LSHR);
    let norm = b.binop(e_norm, m_norm, BINOP_OR);

    // Subnormal: exp in [103, 112] -> (man | 0x800000) >> (126 - exp)
    // Clamp shift to <= 31 so LLVM `lshr` never produces poison on out-of-range lanes.
    let raw_sh = b.binop(b.c_u32(126), exp, BINOP_SUB);
    let sh_ok = b.cmp(raw_sh, b.c_u32(32), ICMP_ULT);
    let safe_sh = b.select(sh_ok, raw_sh, b.c_u32(31));
    let sub = b.binop(b.binop(man, b.c_u32(0x0080_0000), BINOP_OR), safe_sh, BINOP_LSHR);

    let is_sub = b.binop(
        b.cmp(exp, b.c_u32(103), ICMP_UGE),
        b.cmp(exp, b.c_u32(112), ICMP_ULE),
        BINOP_AND,
    );
    let is_norm = b.binop(
        b.cmp(exp, b.c_u32(113), ICMP_UGE),
        b.cmp(exp, b.c_u32(142), ICMP_ULE),
        BINOP_AND,
    );
    let inf_bits = b.c_u32(0x7f80_0000);
    let is_ovf = b.binop(
        b.cmp(exp, b.c_u32(143), ICMP_UGE),
        b.cmp(abs_bits, inf_bits, ICMP_ULT),
        BINOP_AND,
    );
    let is_inf = b.cmp(abs_bits, inf_bits, ICMP_EQ);
    let is_nan = b.cmp(abs_bits, inf_bits, ICMP_UGT);
    let qnan = b.binop(b.c_u32(0x7e00), b.binop(m_norm, b.c_u32(0x03ff), BINOP_AND), BINOP_OR);

    let mag = b.select(is_sub, sub, b.c_u32(0));
    let mag = b.select(is_norm, norm, mag);
    let mag = b.select(is_ovf, b.c_u32(0x7bff), mag);
    let mag = b.select(is_inf, b.c_u32(0x7c00), mag);
    let mag = b.select(is_nan, qnan, mag);
    b.binop(sign, mag, BINOP_OR)
}

/// Bit-exact Direct3D round-toward-zero (RTZ) encoder from `f32` to unsigned 11-bit (`mbits=6`)
/// or 10-bit (`mbits=5`) float:
/// - Truncates mantissa bits directly from `f32` toward zero (including subnormals).
/// - Clamps negative values (including `-Inf` / `-0.0`) to `0` and finite overflow to max finite.
/// - Preserves `+Inf` and maps NaN to quiet NaN.
fn pack_f32_to_ufloat(b: &AirFnBuilder, f: u64, mbits: u32) -> u64 {
    let bits = b.bitcast(f, b.t.i32);
    let is_neg = b.cmp(b.binop(bits, b.c_u32(31), BINOP_LSHR), b.c_u32(0), ICMP_UGT);
    let abs_bits = b.binop(bits, b.c_u32(0x7fff_ffff), BINOP_AND);
    let exp = b.binop(abs_bits, b.c_u32(23), BINOP_LSHR);
    let man = b.binop(abs_bits, b.c_u32(0x007f_ffff), BINOP_AND);

    let mshift = 23 - mbits;
    let e_norm = b.binop(b.binop(exp, b.c_u32(112), BINOP_SUB), b.c_u32(mbits), BINOP_SHL);
    let m_norm = b.binop(man, b.c_u32(mshift), BINOP_LSHR);
    let norm = b.binop(e_norm, m_norm, BINOP_OR);

    let raw_sh = b.binop(b.c_u32(136 - mbits), exp, BINOP_SUB);
    let sh_ok = b.cmp(raw_sh, b.c_u32(32), ICMP_ULT);
    let safe_sh = b.select(sh_ok, raw_sh, b.c_u32(31));
    let sub = b.binop(b.binop(man, b.c_u32(0x0080_0000), BINOP_OR), safe_sh, BINOP_LSHR);

    let is_sub = b.binop(
        b.cmp(exp, b.c_u32(113 - mbits), ICMP_UGE),
        b.cmp(exp, b.c_u32(112), ICMP_ULE),
        BINOP_AND,
    );
    let is_norm = b.binop(
        b.cmp(exp, b.c_u32(113), ICMP_UGE),
        b.cmp(exp, b.c_u32(142), ICMP_ULE),
        BINOP_AND,
    );
    let inf_bits = b.c_u32(0x7f80_0000);
    let is_ovf = b.binop(
        b.cmp(exp, b.c_u32(143), ICMP_UGE),
        b.cmp(abs_bits, inf_bits, ICMP_ULT),
        BINOP_AND,
    );
    let is_inf = b.cmp(abs_bits, inf_bits, ICMP_EQ);
    let is_nan = b.cmp(abs_bits, inf_bits, ICMP_UGT);

    let max_fin = b.c_u32((0x1fu32 << mbits) - 1);
    let pos_inf = b.c_u32(0x1fu32 << mbits);
    let qnan = b.c_u32((0x1fu32 << mbits) | (1u32 << (mbits - 1)));

    let res = b.select(is_sub, sub, b.c_u32(0));
    let res = b.select(is_norm, norm, res);
    let res = b.select(is_ovf, max_fin, res);
    let res = b.select(is_inf, pos_inf, res);
    let res = b.select(is_neg, b.c_u32(0), res);
    b.select(is_nan, qnan, res)
}

fn clamp_u32(b: &AirFnBuilder, v: u64, max_u: u32) -> u64 {
    let hi = b.c_u32(max_u);
    let gt = b.cmp(v, hi, ICMP_UGT);
    b.select(gt, hi, v)
}

fn clamp_i32(b: &AirFnBuilder, v: u64, min_i: i32, max_i: i32) -> u64 {
    let lo = b.c_i32(min_i);
    let hi = b.c_i32(max_i);
    let v1 = b.select(b.cmp(v, hi, ICMP_SGT), hi, v);
    b.select(b.cmp(v1, lo, ICMP_SLT), lo, v1)
}

fn saturate_int(b: &AirFnBuilder, v: u64, bits: u32, signed: bool) -> u64 {
    match (bits, signed) {
        (8, false) => clamp_u32(b, v, u8::MAX as u32),
        (16, false) => clamp_u32(b, v, u16::MAX as u32),
        (8, true) => clamp_i32(b, v, i8::MIN as i32, i8::MAX as i32),
        (16, true) => clamp_i32(b, v, i16::MIN as i32, i16::MAX as i32),
        _ => v,
    }
}

/// Emit a byte-offset bounds check (`coord64 * bpe + bpe <= byte_size`) returning the
/// `i8 addrspace(1)*` element pointer inside `ok_bb` or branching to `oob_bb`.
fn emit_bounds_check(
    b: &AirFnBuilder,
    va: u64,
    coord64: u64,
    byte_size: u64,
    bpe: u64,
    oob_bb: usize,
) -> u64 {
    let ok_bb = b.new_bb();
    let bpe_c = b.c_i64(bpe as i64);
    let off = if bpe == 1 {
        coord64
    } else {
        b.binop(coord64, bpe_c, BINOP_MUL)
    };
    let end = b.binop(off, bpe_c, BINOP_ADD);
    let in_bounds = b.cmp(end, byte_size, ICMP_ULE);
    b.cond_br(in_bounds, ok_bb, oob_bb);
    b.set_bb(ok_bb);
    b.gep1(b.t.i8, va, off)
}

fn load_elem_u32(b: &AirFnBuilder, p_i8: u64, byte_off: i64, bits: u32, signed: bool) -> u64 {
    let p = if byte_off == 0 {
        p_i8
    } else {
        let o = b.c_i64(byte_off);
        b.gep1(b.t.i8, p_i8, o)
    };
    match bits {
        8 => {
            let v = b.load(p, b.t.i8, 1);
            if signed {
                b.sext(v, b.t.i32)
            } else {
                b.zext(v, b.t.i32)
            }
        }
        16 => {
            let p16 = b.bitcast(p, b.t.i16_p1);
            let v = b.load(p16, b.t.i16, 2);
            if signed {
                b.sext(v, b.t.i32)
            } else {
                b.zext(v, b.t.i32)
            }
        }
        32 => {
            let p32 = b.bitcast(p, b.t.i32_p1);
            b.load(p32, b.t.i32, 3)
        }
        _ => unreachable!(),
    }
}

fn load_elem_f32(b: &AirFnBuilder, p_i8: u64, byte_off: i64, is_half: bool) -> u64 {
    let p = if byte_off == 0 {
        p_i8
    } else {
        let o = b.c_i64(byte_off);
        b.gep1(b.t.i8, p_i8, o)
    };
    if is_half {
        let ph = b.bitcast(p, b.t.half_p1);
        let h = b.load(ph, b.t.half, 2);
        b.fpext(h, b.t.f32)
    } else {
        let pf = b.bitcast(p, b.t.f32_p1);
        b.load(pf, b.t.f32, 3)
    }
}

fn store_elem_int(b: &AirFnBuilder, p_i8: u64, byte_off: i64, val_i32: u64, bits: u32) {
    let p = if byte_off == 0 {
        p_i8
    } else {
        let o = b.c_i64(byte_off);
        b.gep1(b.t.i8, p_i8, o)
    };
    match bits {
        8 => {
            let v = b.trunc(val_i32, b.t.i8);
            b.store(p, v, 1);
        }
        16 => {
            let p16 = b.bitcast(p, b.t.i16_p1);
            let v = b.trunc(val_i32, b.t.i16);
            b.store(p16, v, 2);
        }
        32 => {
            let p32 = b.bitcast(p, b.t.i32_p1);
            b.store(p32, val_i32, 3);
        }
        _ => unreachable!(),
    }
}

fn store_elem_f32(b: &AirFnBuilder, p_i8: u64, byte_off: i64, val_f32: u64, is_half: bool) {
    let p = if byte_off == 0 {
        p_i8
    } else {
        let o = b.c_i64(byte_off);
        b.gep1(b.t.i8, p_i8, o)
    };
    if is_half {
        let p16 = b.bitcast(p, b.t.i16_p1);
        let h_bits = f32_to_f16_rtz(b, val_f32);
        let h16 = b.trunc(h_bits, b.t.i16);
        b.store(p16, h16, 2);
    } else {
        let pf = b.bitcast(p, b.t.f32_p1);
        b.store(pf, val_f32, 3);
    }
}

#[derive(Clone, Copy)]
struct FcHandle {
    gv_vid: u64,
    is_fc_def_vid: u64,
    is_fc_def_fnty: u64,
}

/// Loads an optional `i64` Metal function constant mask, defaulting to `u64::MAX` (`-1i64`)
/// when the caller did not specify the function constant in `MTLFunctionConstantValues`.
fn load_fc_mask(b: &AirFnBuilder, fc: FcHandle) -> u64 {
    let gv = b.mod_val(fc.gv_vid);
    let p8 = b.bitcast(gv, b.t.i8_p2);
    let has = b.emit_call_val(fc.is_fc_def_fnty, fc.is_fc_def_vid, &[p8]);
    let raw = b.load(gv, b.t.i64, 4); // align 8
    b.select(has, raw, b.c_i64(-1))
}

/// Gates a switch arm on `(fc_mask & bits) != 0`, entering a new basic block if active or
/// jumping directly to `fallback_bb` so Metal's compiler DCEs every inactive format arm.
fn gate_fc_bits(b: &AirFnBuilder, fc_mask: u64, bits: u64, fallback_bb: usize) {
    let masked = b.binop(fc_mask, b.c_i64(bits as i64), BINOP_AND);
    let active = b.cmp(masked, b.c_i64(0), ICMP_NE);
    let body_bb = b.new_bb();
    b.cond_br(active, body_bb, fallback_bb);
    b.set_bb(body_bb);
}

/// Emit `@__port_tbuf_read_int_slow(i8 addrspace(1)* %va, i64 %md, i32 %coord) -> { <4 x i32>, i8 }`
/// (handles both `ReadU32` and `ReadS32`).
fn emit_read_int_slow(
    w: &mut W,
    mw: u32,
    module_val_size: u64,
    t: CommonTypes,
    ret_struct_ty: u64,
    fc: FcHandle,
) -> usize {
    let b = AirFnBuilder::new(module_val_size, 3, t);
    let entry_bb = b.new_bb();
    let oob_bb = b.new_bb();
    b.set_bb(entry_bb);

    let va = b.param(0);
    let md = b.param(1);
    let coord = b.param(2);

    let fc_mask = load_fc_mask(&b, fc);
    let coord64 = b.zext(coord, t.i64);
    let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
    let fmt64 = b.binop(md, b.c_i64(SW_FORMAT_OFFSET as i64), BINOP_LSHR);
    let fmt = b.binop(b.trunc(fmt64, t.i32), b.c_u32(0x3f), BINOP_AND);
    let swz64 = b.binop(md, b.c_i64(SWIZZLE_OFFSET as i64), BINOP_LSHR);
    let swz = b.binop(b.trunc(swz64, t.i32), b.c_u32(0xfff), BINOP_AND);

    let formats: &[(SwTypedFormat, u32, u32, bool)] = &[
        (SwTypedFormat::R32Uint, 32, 1, false),
        (SwTypedFormat::R32G32Uint, 32, 2, false),
        (SwTypedFormat::R32G32B32Uint, 32, 3, false),
        (SwTypedFormat::R32G32B32A32Uint, 32, 4, false),
        (SwTypedFormat::R32Sint, 32, 1, true),
        (SwTypedFormat::R32G32Sint, 32, 2, true),
        (SwTypedFormat::R32G32B32Sint, 32, 3, true),
        (SwTypedFormat::R32G32B32A32Sint, 32, 4, true),
        (SwTypedFormat::R16Uint, 16, 1, false),
        (SwTypedFormat::R16G16Uint, 16, 2, false),
        (SwTypedFormat::R16G16B16A16Uint, 16, 4, false),
        (SwTypedFormat::R16Sint, 16, 1, true),
        (SwTypedFormat::R16G16Sint, 16, 2, true),
        (SwTypedFormat::R16G16B16A16Sint, 16, 4, true),
        (SwTypedFormat::R8Uint, 8, 1, false),
        (SwTypedFormat::R8G8Uint, 8, 2, false),
        (SwTypedFormat::R8G8B8A8Uint, 8, 4, false),
        (SwTypedFormat::R8Sint, 8, 1, true),
        (SwTypedFormat::R8G8Sint, 8, 2, true),
        (SwTypedFormat::R8G8B8A8Sint, 8, 4, true),
    ];

    let mut cases = Vec::with_capacity(formats.len() + 1);
    let mut bbs = Vec::with_capacity(formats.len());
    for &(sf, _, _, _) in formats {
        let bb = b.new_bb();
        bbs.push(bb);
        cases.push((b.c_u32(sf as u32), bb));
    }
    let bb_10a2 = b.new_bb();
    cases.push((b.c_u32(SwTypedFormat::R10G10B10A2Uint as u32), bb_10a2));

    b.switch(t.i32, fmt, oob_bb, &cases);

    // Reserve a single shared epilogue block so `apply_swizzle` is emitted once instead of 21x.
    let merge_bb = b.new_bb();
    let direct_bb = b.new_bb();
    let swz_bb = b.new_bb();
    let mut incoming: Vec<(u64, usize)> = Vec::with_capacity(formats.len() + 1);

    for (idx, &(sf, bits, lanes, signed)) in formats.iter().enumerate() {
        b.set_bb(bbs[idx]);
        gate_fc_bits(&b, fc_mask, tbuf_format_bit(sf), oob_bb);
        let elem_ptr = emit_bounds_check(&b, va, coord64, byte_size, sf.bpe(), oob_bb);
        let stride = (bits / 8) as i64;
        let x = load_elem_u32(&b, elem_ptr, 0, bits, signed);
        let y = if lanes >= 2 { load_elem_u32(&b, elem_ptr, stride, bits, signed) } else { b.c_i32(0) };
        let z = if lanes >= 3 { load_elem_u32(&b, elem_ptr, stride * 2, bits, signed) } else { b.c_i32(0) };
        let wv = if lanes >= 4 { load_elem_u32(&b, elem_ptr, stride * 3, bits, signed) } else { b.c_i32(1) };
        let vec = b.make_v4i32(x, y, z, wv);
        incoming.push((vec, b.cur_bb()));
        b.br(merge_bb);
    }

    // R10G10B10A2_UINT
    b.set_bb(bb_10a2);
    gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R10G10B10A2Uint), oob_bb);
    let elem_ptr = emit_bounds_check(&b, va, coord64, byte_size, 4, oob_bb);
    let raw = load_elem_u32(&b, elem_ptr, 0, 32, false);
    let m10 = b.c_u32(0x3ff);
    let x = b.binop(raw, m10, BINOP_AND);
    let y = b.binop(b.binop(raw, b.c_u32(10), BINOP_LSHR), m10, BINOP_AND);
    let z = b.binop(b.binop(raw, b.c_u32(20), BINOP_LSHR), m10, BINOP_AND);
    let wv = b.binop(raw, b.c_u32(30), BINOP_LSHR);
    let vec = b.make_v4i32(x, y, z, wv);
    incoming.push((vec, b.cur_bb()));
    b.br(merge_bb);

    // Shared swizzle / return epilogue (swizzle DCE'd when TBUF_SWIZZLE_BIT == 0).
    b.set_bb(merge_bb);
    let merged = b.phi(t.v4i32, &incoming);
    let swz_on = b.cmp(b.binop(fc_mask, b.c_i64(TBUF_SWIZZLE_BIT as i64), BINOP_AND), b.c_i64(0), ICMP_NE);
    let not_id = b.cmp(swz, b.c_u32(DEFAULT_SWIZZLE), ICMP_NE);
    let need_swz = b.binop(swz_on, not_id, BINOP_AND);
    b.cond_br(need_swz, swz_bb, direct_bb);

    b.set_bb(direct_bb);
    let r0 = b.pack_read_ret(ret_struct_ty, merged);
    b.ret_val(r0);

    b.set_bb(swz_bb);
    let vs = b.apply_swizzle(merged, swz, false);
    let r1 = b.pack_read_ret(ret_struct_ty, vs);
    b.ret_val(r1);

    // OOB -> { <0, 0, 0, 0>, i8 1 }
    b.set_bb(oob_bb);
    let zvec = b.c_null(t.v4i32);
    let oob_ret = b.pack_read_ret(ret_struct_ty, zvec);
    b.ret_val(oob_ret);

    b.finish(w, mw)
}

/// Emit `@__port_tbuf_read_f32_slow(i8 addrspace(1)* %va, i64 %md, i32 %coord) -> { <4 x float>, i8 }`.
fn emit_read_f32_slow(
    w: &mut W,
    mw: u32,
    module_val_size: u64,
    t: CommonTypes,
    ret_struct_ty: u64,
    fc: FcHandle,
) -> usize {
    let b = AirFnBuilder::new(module_val_size, 3, t);
    let entry_bb = b.new_bb();
    let oob_bb = b.new_bb();
    b.set_bb(entry_bb);

    let va = b.param(0);
    let md = b.param(1);
    let coord = b.param(2);

    let fc_mask = load_fc_mask(&b, fc);
    let coord64 = b.zext(coord, t.i64);
    let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
    let fmt64 = b.binop(md, b.c_i64(SW_FORMAT_OFFSET as i64), BINOP_LSHR);
    let fmt = b.binop(b.trunc(fmt64, t.i32), b.c_u32(0x3f), BINOP_AND);
    let swz64 = b.binop(md, b.c_i64(SWIZZLE_OFFSET as i64), BINOP_LSHR);
    let swz = b.binop(b.trunc(swz64, t.i32), b.c_u32(0xfff), BINOP_AND);

    let all_f_formats = [
        SwTypedFormat::R32Float,
        SwTypedFormat::R32G32Float,
        SwTypedFormat::R32G32B32Float,
        SwTypedFormat::R32G32B32A32Float,
        SwTypedFormat::R16Float,
        SwTypedFormat::R16G16Float,
        SwTypedFormat::R16G16B16A16Float,
        SwTypedFormat::R8Unorm,
        SwTypedFormat::R8G8Unorm,
        SwTypedFormat::R8G8B8A8Unorm,
        SwTypedFormat::B8G8R8A8Unorm,
        SwTypedFormat::B8G8R8X8Unorm,
        SwTypedFormat::A8Unorm,
        SwTypedFormat::R8G8B8A8UnormSrgb,
        SwTypedFormat::B8G8R8A8UnormSrgb,
        SwTypedFormat::R8Snorm,
        SwTypedFormat::R8G8Snorm,
        SwTypedFormat::R8G8B8A8Snorm,
        SwTypedFormat::R16Unorm,
        SwTypedFormat::R16G16Unorm,
        SwTypedFormat::R16G16B16A16Unorm,
        SwTypedFormat::R16Snorm,
        SwTypedFormat::R16G16Snorm,
        SwTypedFormat::R16G16B16A16Snorm,
        SwTypedFormat::R10G10B10A2Unorm,
        SwTypedFormat::R11G11B10Float,
    ];

    let mut cases = Vec::with_capacity(all_f_formats.len());
    let mut bbs = Vec::with_capacity(all_f_formats.len());
    for &sf in &all_f_formats {
        let bb = b.new_bb();
        bbs.push(bb);
        cases.push((b.c_u32(sf as u32), bb));
    }
    b.switch(t.i32, fmt, oob_bb, &cases);

    // Reserve a single shared epilogue block so `apply_swizzle` is emitted once instead of 26x.
    let merge_bb = b.new_bb();
    let direct_bb = b.new_bb();
    let swz_bb = b.new_bb();
    let mut incoming: Vec<(u64, usize)> = Vec::with_capacity(all_f_formats.len());

    for (idx, &sf) in all_f_formats.iter().enumerate() {
        b.set_bb(bbs[idx]);
        gate_fc_bits(&b, fc_mask, tbuf_format_bit(sf), oob_bb);
        let ep = emit_bounds_check(&b, va, coord64, byte_size, sf.bpe(), oob_bb);
        let f0 = b.c_f32(0.0);
        let f1 = b.c_f32(1.0);
        let vec = match sf {
            SwTypedFormat::R32Float
            | SwTypedFormat::R32G32Float
            | SwTypedFormat::R32G32B32Float
            | SwTypedFormat::R32G32B32A32Float => {
                let lanes = (sf.bpe() / 4) as usize;
                let x = load_elem_f32(&b, ep, 0, false);
                let y = if lanes >= 2 { load_elem_f32(&b, ep, 4, false) } else { f0 };
                let z = if lanes >= 3 { load_elem_f32(&b, ep, 8, false) } else { f0 };
                let wv = if lanes >= 4 { load_elem_f32(&b, ep, 12, false) } else { f1 };
                b.make_v4f32(x, y, z, wv)
            }
            SwTypedFormat::R16Float | SwTypedFormat::R16G16Float | SwTypedFormat::R16G16B16A16Float => {
                let lanes = (sf.bpe() / 2) as usize;
                let x = load_elem_f32(&b, ep, 0, true);
                let y = if lanes >= 2 { load_elem_f32(&b, ep, 2, true) } else { f0 };
                let z = if lanes >= 3 { load_elem_f32(&b, ep, 4, true) } else { f0 };
                let wv = if lanes >= 4 { load_elem_f32(&b, ep, 6, true) } else { f1 };
                b.make_v4f32(x, y, z, wv)
            }
            SwTypedFormat::R8Unorm | SwTypedFormat::R8G8Unorm => {
                let lanes = sf.bpe() as usize;
                let inv = 1.0f32 / 255.0;
                let x = unorm_to_f32(&b, load_elem_u32(&b, ep, 0, 8, false), inv);
                let y = if lanes >= 2 { unorm_to_f32(&b, load_elem_u32(&b, ep, 1, 8, false), inv) } else { f0 };
                b.make_v4f32(x, y, f0, f1)
            }
            SwTypedFormat::R8G8B8A8Unorm => {
                let raw = load_elem_u32(&b, ep, 0, 32, false);
                let m8 = b.c_u32(0xff);
                let inv = 1.0f32 / 255.0;
                let x = unorm_to_f32(&b, b.binop(raw, m8, BINOP_AND), inv);
                let y = unorm_to_f32(&b, b.binop(b.binop(raw, b.c_u32(8), BINOP_LSHR), m8, BINOP_AND), inv);
                let z = unorm_to_f32(&b, b.binop(b.binop(raw, b.c_u32(16), BINOP_LSHR), m8, BINOP_AND), inv);
                let wv = unorm_to_f32(&b, b.binop(raw, b.c_u32(24), BINOP_LSHR), inv);
                b.make_v4f32(x, y, z, wv)
            }
            SwTypedFormat::B8G8R8A8Unorm | SwTypedFormat::B8G8R8X8Unorm => {
                let raw = load_elem_u32(&b, ep, 0, 32, false);
                let m8 = b.c_u32(0xff);
                let inv = 1.0f32 / 255.0;
                let bv = unorm_to_f32(&b, b.binop(raw, m8, BINOP_AND), inv);
                let gv = unorm_to_f32(&b, b.binop(b.binop(raw, b.c_u32(8), BINOP_LSHR), m8, BINOP_AND), inv);
                let rv = unorm_to_f32(&b, b.binop(b.binop(raw, b.c_u32(16), BINOP_LSHR), m8, BINOP_AND), inv);
                let av = if sf == SwTypedFormat::B8G8R8A8Unorm {
                    unorm_to_f32(&b, b.binop(raw, b.c_u32(24), BINOP_LSHR), inv)
                } else {
                    f1
                };
                b.make_v4f32(rv, gv, bv, av)
            }
            SwTypedFormat::A8Unorm => {
                let av = unorm_to_f32(&b, load_elem_u32(&b, ep, 0, 8, false), 1.0 / 255.0);
                b.make_v4f32(f0, f0, f0, av)
            }
            SwTypedFormat::R8G8B8A8UnormSrgb | SwTypedFormat::B8G8R8A8UnormSrgb => {
                let c0 = srgb_byte_to_linear(&b, load_elem_u32(&b, ep, 0, 8, false));
                let c1 = srgb_byte_to_linear(&b, load_elem_u32(&b, ep, 1, 8, false));
                let c2 = srgb_byte_to_linear(&b, load_elem_u32(&b, ep, 2, 8, false));
                let a = unorm_to_f32(&b, load_elem_u32(&b, ep, 3, 8, false), 1.0 / 255.0);
                if sf == SwTypedFormat::B8G8R8A8UnormSrgb {
                    b.make_v4f32(c2, c1, c0, a)
                } else {
                    b.make_v4f32(c0, c1, c2, a)
                }
            }
            SwTypedFormat::R8Snorm | SwTypedFormat::R8G8Snorm | SwTypedFormat::R8G8B8A8Snorm => {
                let lanes = sf.bpe() as usize;
                let inv = 1.0f32 / 127.0;
                let x = snorm_to_f32(&b, load_elem_u32(&b, ep, 0, 8, true), inv);
                let y = if lanes >= 2 { snorm_to_f32(&b, load_elem_u32(&b, ep, 1, 8, true), inv) } else { f0 };
                let z = if lanes >= 3 { snorm_to_f32(&b, load_elem_u32(&b, ep, 2, 8, true), inv) } else { f0 };
                let wv = if lanes >= 4 { snorm_to_f32(&b, load_elem_u32(&b, ep, 3, 8, true), inv) } else { f1 };
                b.make_v4f32(x, y, z, wv)
            }
            SwTypedFormat::R16Unorm | SwTypedFormat::R16G16Unorm | SwTypedFormat::R16G16B16A16Unorm => {
                let lanes = (sf.bpe() / 2) as usize;
                let inv = 1.0f32 / 65535.0;
                let x = unorm_to_f32(&b, load_elem_u32(&b, ep, 0, 16, false), inv);
                let y = if lanes >= 2 { unorm_to_f32(&b, load_elem_u32(&b, ep, 2, 16, false), inv) } else { f0 };
                let z = if lanes >= 3 { unorm_to_f32(&b, load_elem_u32(&b, ep, 4, 16, false), inv) } else { f0 };
                let wv = if lanes >= 4 { unorm_to_f32(&b, load_elem_u32(&b, ep, 6, 16, false), inv) } else { f1 };
                b.make_v4f32(x, y, z, wv)
            }
            SwTypedFormat::R16Snorm | SwTypedFormat::R16G16Snorm | SwTypedFormat::R16G16B16A16Snorm => {
                let lanes = (sf.bpe() / 2) as usize;
                let inv = 1.0f32 / 32767.0;
                let x = snorm_to_f32(&b, load_elem_u32(&b, ep, 0, 16, true), inv);
                let y = if lanes >= 2 { snorm_to_f32(&b, load_elem_u32(&b, ep, 2, 16, true), inv) } else { f0 };
                let z = if lanes >= 3 { snorm_to_f32(&b, load_elem_u32(&b, ep, 4, 16, true), inv) } else { f0 };
                let wv = if lanes >= 4 { snorm_to_f32(&b, load_elem_u32(&b, ep, 6, 16, true), inv) } else { f1 };
                b.make_v4f32(x, y, z, wv)
            }
            SwTypedFormat::R10G10B10A2Unorm => {
                let raw = load_elem_u32(&b, ep, 0, 32, false);
                let m10 = b.c_u32(0x3ff);
                let r = unorm_to_f32(&b, b.binop(raw, m10, BINOP_AND), 1.0 / 1023.0);
                let g = unorm_to_f32(&b, b.binop(b.binop(raw, b.c_u32(10), BINOP_LSHR), m10, BINOP_AND), 1.0 / 1023.0);
                let bv = unorm_to_f32(&b, b.binop(b.binop(raw, b.c_u32(20), BINOP_LSHR), m10, BINOP_AND), 1.0 / 1023.0);
                let a = unorm_to_f32(&b, b.binop(raw, b.c_u32(30), BINOP_LSHR), 1.0 / 3.0);
                b.make_v4f32(r, g, bv, a)
            }
            SwTypedFormat::R11G11B10Float => {
                let raw = load_elem_u32(&b, ep, 0, 32, false);
                let r_bits = b.binop(raw, b.c_u32(0x7ff), BINOP_AND);
                let g_bits = b.binop(b.binop(raw, b.c_u32(11), BINOP_LSHR), b.c_u32(0x7ff), BINOP_AND);
                let b_bits = b.binop(raw, b.c_u32(22), BINOP_LSHR);
                let r = unpack_ufloat_to_f32(&b, r_bits, 6);
                let g = unpack_ufloat_to_f32(&b, g_bits, 6);
                let bv = unpack_ufloat_to_f32(&b, b_bits, 5);
                b.make_v4f32(r, g, bv, f1)
            }
            _ => unreachable!(),
        };
        incoming.push((vec, b.cur_bb()));
        b.br(merge_bb);
    }

    // Shared swizzle / return epilogue (swizzle DCE'd when TBUF_SWIZZLE_BIT == 0).
    b.set_bb(merge_bb);
    let merged = b.phi(t.v4f32, &incoming);
    let swz_on = b.cmp(b.binop(fc_mask, b.c_i64(TBUF_SWIZZLE_BIT as i64), BINOP_AND), b.c_i64(0), ICMP_NE);
    let not_id = b.cmp(swz, b.c_u32(DEFAULT_SWIZZLE), ICMP_NE);
    let need_swz = b.binop(swz_on, not_id, BINOP_AND);
    b.cond_br(need_swz, swz_bb, direct_bb);

    b.set_bb(direct_bb);
    let r0 = b.pack_read_ret(ret_struct_ty, merged);
    b.ret_val(r0);

    b.set_bb(swz_bb);
    let vs = b.apply_swizzle(merged, swz, true);
    let r1 = b.pack_read_ret(ret_struct_ty, vs);
    b.ret_val(r1);

    b.set_bb(oob_bb);
    let zvec = b.c_null(t.v4f32);
    let oob_ret = b.pack_read_ret(ret_struct_ty, zvec);
    b.ret_val(oob_ret);

    b.finish(w, mw)
}

/// Emit `@__port_tbuf_write_int_slow(i8 addrspace(1)* %va, i64 %md, i32 %coord, <4 x i32> %val) -> void`.
fn emit_write_int_slow(
    w: &mut W,
    mw: u32,
    module_val_size: u64,
    t: CommonTypes,
    fc: FcHandle,
) -> usize {
    let b = AirFnBuilder::new(module_val_size, 4, t);
    let entry_bb = b.new_bb();
    let done_bb = b.new_bb();
    b.set_bb(entry_bb);

    let va = b.param(0);
    let md = b.param(1);
    let coord = b.param(2);
    let val = b.param(3);

    let fc_mask = load_fc_mask(&b, fc);
    let coord64 = b.zext(coord, t.i64);
    let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
    let fmt64 = b.binop(md, b.c_i64(SW_FORMAT_OFFSET as i64), BINOP_LSHR);
    let fmt = b.binop(b.trunc(fmt64, t.i32), b.c_u32(0x3f), BINOP_AND);

    let x = b.extractelt(val, b.c_i32(0));
    let y = b.extractelt(val, b.c_i32(1));
    let z = b.extractelt(val, b.c_i32(2));
    let wv = b.extractelt(val, b.c_i32(3));

    // Direct3D requires narrowing integer UAV stores to saturate to the destination range
    // (`[0, max]` for UINT, `[min, max]` for SINT) rather than wrapping/truncating.
    let groups: &[(u32, u32, bool, &[SwTypedFormat])] = &[
        (32, 1, false, &[SwTypedFormat::R32Uint, SwTypedFormat::R32Sint]),
        (32, 2, false, &[SwTypedFormat::R32G32Uint, SwTypedFormat::R32G32Sint]),
        (32, 3, false, &[SwTypedFormat::R32G32B32Uint, SwTypedFormat::R32G32B32Sint]),
        (32, 4, false, &[SwTypedFormat::R32G32B32A32Uint, SwTypedFormat::R32G32B32A32Sint]),
        (16, 1, false, &[SwTypedFormat::R16Uint]),
        (16, 2, false, &[SwTypedFormat::R16G16Uint]),
        (16, 4, false, &[SwTypedFormat::R16G16B16A16Uint]),
        (16, 1, true, &[SwTypedFormat::R16Sint]),
        (16, 2, true, &[SwTypedFormat::R16G16Sint]),
        (16, 4, true, &[SwTypedFormat::R16G16B16A16Sint]),
        (8, 1, false, &[SwTypedFormat::R8Uint]),
        (8, 2, false, &[SwTypedFormat::R8G8Uint]),
        (8, 4, false, &[SwTypedFormat::R8G8B8A8Uint]),
        (8, 1, true, &[SwTypedFormat::R8Sint]),
        (8, 2, true, &[SwTypedFormat::R8G8Sint]),
        (8, 4, true, &[SwTypedFormat::R8G8B8A8Sint]),
    ];

    let mut cases = Vec::new();
    let mut bbs = Vec::with_capacity(groups.len());
    for &(_, _, _, sfs) in groups {
        let bb = b.new_bb();
        bbs.push(bb);
        for &sf in sfs {
            cases.push((b.c_u32(sf as u32), bb));
        }
    }
    let bb_10a2 = b.new_bb();
    cases.push((b.c_u32(SwTypedFormat::R10G10B10A2Uint as u32), bb_10a2));

    b.switch(t.i32, fmt, done_bb, &cases);

    for (idx, &(bits, lanes, signed, sfs)) in groups.iter().enumerate() {
        b.set_bb(bbs[idx]);
        let group_bits = sfs.iter().fold(0u64, |acc, &sf| acc | tbuf_format_bit(sf));
        gate_fc_bits(&b, fc_mask, group_bits, done_bb);
        let ep = emit_bounds_check(&b, va, coord64, byte_size, sfs[0].bpe(), done_bb);
        let stride = (bits / 8) as i64;
        let sx = saturate_int(&b, x, bits, signed);
        store_elem_int(&b, ep, 0, sx, bits);
        if lanes >= 2 {
            let sy = saturate_int(&b, y, bits, signed);
            store_elem_int(&b, ep, stride, sy, bits);
        }
        if lanes >= 3 {
            let sz = saturate_int(&b, z, bits, signed);
            store_elem_int(&b, ep, stride * 2, sz, bits);
        }
        if lanes >= 4 {
            let sw = saturate_int(&b, wv, bits, signed);
            store_elem_int(&b, ep, stride * 3, sw, bits);
        }
        b.ret_void();
    }

    b.set_bb(bb_10a2);
    gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R10G10B10A2Uint), done_bb);
    let ep = emit_bounds_check(&b, va, coord64, byte_size, 4, done_bb);
    let r = clamp_u32(&b, x, 0x3ff);
    let g = b.binop(clamp_u32(&b, y, 0x3ff), b.c_u32(10), BINOP_SHL);
    let bv = b.binop(clamp_u32(&b, z, 0x3ff), b.c_u32(20), BINOP_SHL);
    let a = b.binop(clamp_u32(&b, wv, 3), b.c_u32(30), BINOP_SHL);
    let packed = b.binop(b.binop(r, g, BINOP_OR), b.binop(bv, a, BINOP_OR), BINOP_OR);
    store_elem_int(&b, ep, 0, packed, 32);
    b.ret_void();

    b.set_bb(done_bb);
    b.ret_void();

    b.finish(w, mw)
}

/// Emit `@__port_tbuf_write_f32_slow(i8 addrspace(1)* %va, i64 %md, i32 %coord, <4 x float> %val) -> void`.
fn emit_write_f32_slow(
    w: &mut W,
    mw: u32,
    module_val_size: u64,
    t: CommonTypes,
    fc: FcHandle,
) -> usize {
    let b = AirFnBuilder::new(module_val_size, 4, t);
    let entry_bb = b.new_bb();
    let done_bb = b.new_bb();
    b.set_bb(entry_bb);

    let va = b.param(0);
    let md = b.param(1);
    let coord = b.param(2);
    let val = b.param(3);

    let fc_mask = load_fc_mask(&b, fc);
    let coord64 = b.zext(coord, t.i64);
    let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
    let fmt64 = b.binop(md, b.c_i64(SW_FORMAT_OFFSET as i64), BINOP_LSHR);
    let fmt = b.binop(b.trunc(fmt64, t.i32), b.c_u32(0x3f), BINOP_AND);

    let x = b.extractelt(val, b.c_i32(0));
    let y = b.extractelt(val, b.c_i32(1));
    let z = b.extractelt(val, b.c_i32(2));
    let wv = b.extractelt(val, b.c_i32(3));

    let all_f_formats = [
        SwTypedFormat::R32Float,
        SwTypedFormat::R32G32Float,
        SwTypedFormat::R32G32B32Float,
        SwTypedFormat::R32G32B32A32Float,
        SwTypedFormat::R16Float,
        SwTypedFormat::R16G16Float,
        SwTypedFormat::R16G16B16A16Float,
        SwTypedFormat::R8Unorm,
        SwTypedFormat::R8G8Unorm,
        SwTypedFormat::R8G8B8A8Unorm,
        SwTypedFormat::B8G8R8A8Unorm,
        SwTypedFormat::B8G8R8X8Unorm,
        SwTypedFormat::A8Unorm,
        SwTypedFormat::R8Snorm,
        SwTypedFormat::R8G8Snorm,
        SwTypedFormat::R8G8B8A8Snorm,
        SwTypedFormat::R16Unorm,
        SwTypedFormat::R16G16Unorm,
        SwTypedFormat::R16G16B16A16Unorm,
        SwTypedFormat::R16Snorm,
        SwTypedFormat::R16G16Snorm,
        SwTypedFormat::R16G16B16A16Snorm,
        SwTypedFormat::R10G10B10A2Unorm,
        SwTypedFormat::R11G11B10Float,
    ];

    let mut cases = Vec::with_capacity(all_f_formats.len());
    let mut bbs = Vec::with_capacity(all_f_formats.len());
    for &sf in &all_f_formats {
        let bb = b.new_bb();
        bbs.push(bb);
        cases.push((b.c_u32(sf as u32), bb));
    }
    b.switch(t.i32, fmt, done_bb, &cases);

    for (idx, &sf) in all_f_formats.iter().enumerate() {
        b.set_bb(bbs[idx]);
        gate_fc_bits(&b, fc_mask, tbuf_format_bit(sf), done_bb);
        let ep = emit_bounds_check(&b, va, coord64, byte_size, sf.bpe(), done_bb);
        match sf {
            SwTypedFormat::R32Float
            | SwTypedFormat::R32G32Float
            | SwTypedFormat::R32G32B32Float
            | SwTypedFormat::R32G32B32A32Float => {
                let lanes = (sf.bpe() / 4) as usize;
                store_elem_f32(&b, ep, 0, x, false);
                if lanes >= 2 { store_elem_f32(&b, ep, 4, y, false); }
                if lanes >= 3 { store_elem_f32(&b, ep, 8, z, false); }
                if lanes >= 4 { store_elem_f32(&b, ep, 12, wv, false); }
            }
            SwTypedFormat::R16Float | SwTypedFormat::R16G16Float | SwTypedFormat::R16G16B16A16Float => {
                let lanes = (sf.bpe() / 2) as usize;
                store_elem_f32(&b, ep, 0, x, true);
                if lanes >= 2 { store_elem_f32(&b, ep, 2, y, true); }
                if lanes >= 3 { store_elem_f32(&b, ep, 4, z, true); }
                if lanes >= 4 { store_elem_f32(&b, ep, 6, wv, true); }
            }
            SwTypedFormat::R8Unorm | SwTypedFormat::R8G8Unorm | SwTypedFormat::R8G8B8A8Unorm => {
                let lanes = sf.bpe() as usize;
                let u0 = f32_to_unorm(&b, x, 255.0);
                store_elem_int(&b, ep, 0, u0, 8);
                if lanes >= 2 { let u1 = f32_to_unorm(&b, y, 255.0); store_elem_int(&b, ep, 1, u1, 8); }
                if lanes >= 3 { let u2 = f32_to_unorm(&b, z, 255.0); store_elem_int(&b, ep, 2, u2, 8); }
                if lanes >= 4 { let u3 = f32_to_unorm(&b, wv, 255.0); store_elem_int(&b, ep, 3, u3, 8); }
            }
            SwTypedFormat::B8G8R8A8Unorm | SwTypedFormat::B8G8R8X8Unorm => {
                let ub = f32_to_unorm(&b, z, 255.0);
                let ug = f32_to_unorm(&b, y, 255.0);
                let ur = f32_to_unorm(&b, x, 255.0);
                let ua = f32_to_unorm(&b, wv, 255.0);
                store_elem_int(&b, ep, 0, ub, 8);
                store_elem_int(&b, ep, 1, ug, 8);
                store_elem_int(&b, ep, 2, ur, 8);
                store_elem_int(&b, ep, 3, ua, 8);
            }
            SwTypedFormat::A8Unorm => {
                let ua = f32_to_unorm(&b, wv, 255.0);
                store_elem_int(&b, ep, 0, ua, 8);
            }
            SwTypedFormat::R8Snorm | SwTypedFormat::R8G8Snorm | SwTypedFormat::R8G8B8A8Snorm => {
                let lanes = sf.bpe() as usize;
                let s0 = f32_to_snorm(&b, x, 127.0);
                store_elem_int(&b, ep, 0, s0, 8);
                if lanes >= 2 { let s1 = f32_to_snorm(&b, y, 127.0); store_elem_int(&b, ep, 1, s1, 8); }
                if lanes >= 3 { let s2 = f32_to_snorm(&b, z, 127.0); store_elem_int(&b, ep, 2, s2, 8); }
                if lanes >= 4 { let s3 = f32_to_snorm(&b, wv, 127.0); store_elem_int(&b, ep, 3, s3, 8); }
            }
            SwTypedFormat::R16Unorm | SwTypedFormat::R16G16Unorm | SwTypedFormat::R16G16B16A16Unorm => {
                let lanes = (sf.bpe() / 2) as usize;
                let u0 = f32_to_unorm(&b, x, 65535.0);
                store_elem_int(&b, ep, 0, u0, 16);
                if lanes >= 2 { let u1 = f32_to_unorm(&b, y, 65535.0); store_elem_int(&b, ep, 2, u1, 16); }
                if lanes >= 3 { let u2 = f32_to_unorm(&b, z, 65535.0); store_elem_int(&b, ep, 4, u2, 16); }
                if lanes >= 4 { let u3 = f32_to_unorm(&b, wv, 65535.0); store_elem_int(&b, ep, 6, u3, 16); }
            }
            SwTypedFormat::R16Snorm | SwTypedFormat::R16G16Snorm | SwTypedFormat::R16G16B16A16Snorm => {
                let lanes = (sf.bpe() / 2) as usize;
                let s0 = f32_to_snorm(&b, x, 32767.0);
                store_elem_int(&b, ep, 0, s0, 16);
                if lanes >= 2 { let s1 = f32_to_snorm(&b, y, 32767.0); store_elem_int(&b, ep, 2, s1, 16); }
                if lanes >= 3 { let s2 = f32_to_snorm(&b, z, 32767.0); store_elem_int(&b, ep, 4, s2, 16); }
                if lanes >= 4 { let s3 = f32_to_snorm(&b, wv, 32767.0); store_elem_int(&b, ep, 6, s3, 16); }
            }
            SwTypedFormat::R10G10B10A2Unorm => {
                let r = f32_to_unorm(&b, x, 1023.0);
                let g = b.binop(f32_to_unorm(&b, y, 1023.0), b.c_u32(10), BINOP_SHL);
                let bv = b.binop(f32_to_unorm(&b, z, 1023.0), b.c_u32(20), BINOP_SHL);
                let a = b.binop(f32_to_unorm(&b, wv, 3.0), b.c_u32(30), BINOP_SHL);
                let packed = b.binop(b.binop(r, g, BINOP_OR), b.binop(bv, a, BINOP_OR), BINOP_OR);
                store_elem_int(&b, ep, 0, packed, 32);
            }
            SwTypedFormat::R11G11B10Float => {
                let r = pack_f32_to_ufloat(&b, x, 6);
                let g = b.binop(pack_f32_to_ufloat(&b, y, 6), b.c_u32(11), BINOP_SHL);
                let bv = b.binop(pack_f32_to_ufloat(&b, z, 5), b.c_u32(22), BINOP_SHL);
                let packed = b.binop(b.binop(r, g, BINOP_OR), bv, BINOP_OR);
                store_elem_int(&b, ep, 0, packed, 32);
            }
            _ => unreachable!(),
        }
        b.ret_void();
    }

    b.set_bb(done_bb);
    b.ret_void();

    b.finish(w, mw)
}

/// Packed `(sw_fmt | (DEFAULT_SWIZZLE << 8))` tag matched against `((md >> 40) as u32) & 0x000f_ff3f`
/// for zero-call inline hot-format fast paths in [`emit_wrapper_fn`].
const fn fmt_default_swz(sf: SwTypedFormat) -> u32 {
    (sf as u32) | (DEFAULT_SWIZZLE << 8)
}

/// Emit the tiny fast-path wrapper function for one `(AirTbufOp, ptr_tid)`.
#[allow(clippy::too_many_arguments)]
fn emit_wrapper_fn(
    w: &mut W,
    mw: u32,
    module_val_size: u64,
    t: CommonTypes,
    op: AirTbufOp,
    tex_tid: u64,
    orig_retty: u64,
    orig_callee_vid: u64,
    orig_callee_fnty: u64,
    orig_param_count: usize,
    slow_vid_and_fnty: Option<(u64, u64)>,
    atomic_global_vid_and_fnty: Option<(u64, u64)>,
    fc: FcHandle,
) -> usize {
    let b = AirFnBuilder::new(module_val_size, orig_param_count as u64, t);
    let entry_bb = b.new_bb();
    let check_md_bb = b.new_bb();
    let fast_bb = b.new_bb();
    let slow_bb = b.new_bb();
    b.set_bb(entry_bb);

    let ptr = b.param(0);
    // Compile-time specialization fast path: when zero software typed-buffer views of any
    // format reachable by `op` exist, skip metadata inspection and software dispatch completely.
    let fc_mask = load_fc_mask(&b, fc);
    let rel_active = b.binop(fc_mask, b.c_i64(op.relevant_mask() as i64), BINOP_AND);
    let no_sw_active = b.cmp(rel_active, b.c_i64(0), ICMP_EQ);
    b.cond_br(no_sw_active, fast_bb, check_md_bb);

    // Load `metadata` at `ptr + 8 bytes` (`&IRDescriptorTableEntry.metadata`).
    b.set_bb(check_md_bb);
    let ptr_i8 = b.bitcast(ptr, t.i8_p2);
    let md_gep = b.gep1(t.i8, ptr_i8, b.c_i64(8));
    let md_ptr = b.bitcast(md_gep, t.i64_p2);
    let md = b.load(md_ptr, t.i64, 4); // align 8
    let fmt64 = b.binop(md, b.c_i64(SW_FORMAT_OFFSET as i64), BINOP_LSHR);
    let fmt32 = b.trunc(fmt64, t.i32);
    let fmt = b.binop(fmt32, b.c_u32(0x3f), BINOP_AND);
    let is_native = b.cmp(fmt, b.c_u32(0), ICMP_EQ);
    b.cond_br(is_native, fast_bb, slow_bb);

    // Fast path (`sw_fmt == 0`): load `%tex` and dispatch original hardware intrinsic.
    b.set_bb(fast_bb);
    let tex = b.load(ptr, tex_tid, 4); // align 8
    let mut fast_args = Vec::with_capacity(orig_param_count);
    fast_args.push(tex);
    for k in 1..orig_param_count {
        fast_args.push(b.param(k as u64));
    }
    match op {
        AirTbufOp::WriteF32 | AirTbufOp::WriteU32 | AirTbufOp::WriteS32 | AirTbufOp::Fence => {
            b.emit_call_void(orig_callee_fnty, orig_callee_vid, &fast_args);
            b.ret_void();
        }
        _ => {
            let r = b.emit_call_val(orig_callee_fnty, orig_callee_vid, &fast_args);
            b.ret_val(r);
        }
    }

    // Slow path (`sw_fmt != 0`): load `gpu_va` (`i8 addrspace(1)*`) at `ptr - 8 bytes`.
    b.set_bb(slow_bb);
    match op {
        AirTbufOp::Fence => {
            // Raw device buffer loads/stores do not use the texture cache; skipping
            // `fence_texture_buffer_1d` also avoids passing a NULL texture resource ID.
            b.ret_void();
        }
        AirTbufOp::GetWidth => {
            // Compute `byte_size / bpe` from `sw_fmt`.
            let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
            let bs32 = b.trunc(byte_size, t.i32);
            // Divide by exact bpe via shift/div (bpe in {1,2,4,8,12,16}).
            let bb1 = b.new_bb();
            let bb2 = b.new_bb();
            let bb4 = b.new_bb();
            let bb8 = b.new_bb();
            let bb12 = b.new_bb();
            let bb16 = b.new_bb();
            let bb0 = b.new_bb();
            let mut cases = Vec::new();
            let mut bpe_masks = [0u64; 6];
            for code in 1u8..=47 {
                // Map each SwTypedFormat discriminant to its exact bpe bucket.
                let sf: SwTypedFormat = unsafe { std::mem::transmute(code) };
                let bit = tbuf_format_bit(sf);
                let target = match sf.bpe() {
                    1 => { bpe_masks[0] |= bit; bb1 }
                    2 => { bpe_masks[1] |= bit; bb2 }
                    4 => { bpe_masks[2] |= bit; bb4 }
                    8 => { bpe_masks[3] |= bit; bb8 }
                    12 => { bpe_masks[4] |= bit; bb12 }
                    16 => { bpe_masks[5] |= bit; bb16 }
                    _ => bb0,
                };
                cases.push((b.c_u32(code as u32), target));
            }
            b.switch(t.i32, fmt, bb0, &cases);
            b.set_bb(bb1);
            gate_fc_bits(&b, fc_mask, bpe_masks[0], bb0);
            b.ret_val(bs32);
            b.set_bb(bb2);
            gate_fc_bits(&b, fc_mask, bpe_masks[1], bb0);
            let r2 = b.binop(bs32, b.c_u32(1), BINOP_LSHR);
            b.ret_val(r2);
            b.set_bb(bb4);
            gate_fc_bits(&b, fc_mask, bpe_masks[2], bb0);
            let r4 = b.binop(bs32, b.c_u32(2), BINOP_LSHR);
            b.ret_val(r4);
            b.set_bb(bb8);
            gate_fc_bits(&b, fc_mask, bpe_masks[3], bb0);
            let r8 = b.binop(bs32, b.c_u32(3), BINOP_LSHR);
            b.ret_val(r8);
            b.set_bb(bb12);
            gate_fc_bits(&b, fc_mask, bpe_masks[4], bb0);
            // `udiv i32 bs32, 12`
            let r12 = b.binop(bs32, b.c_u32(12), BINOP_UDIV);
            b.ret_val(r12);
            b.set_bb(bb16);
            gate_fc_bits(&b, fc_mask, bpe_masks[5], bb0);
            let r16 = b.binop(bs32, b.c_u32(4), BINOP_LSHR);
            b.ret_val(r16);
            b.set_bb(bb0);
            let r0 = b.c_u32(0);
            b.ret_val(r0);
        }
        AirTbufOp::ReadU32 => {
            let va_gep = b.gep1(t.i8, ptr_i8, b.c_i64(-8));
            let va_ptr = b.bitcast(va_gep, t.i8_p1_p2);
            let va = b.load(va_ptr, t.i8_p1, 4);
            // Orig params: (tex, smp, coord, off) -> coord is param(2).
            let coord = b.param(2);
            let fmt_swz = b.binop(fmt32, b.c_u32(0x000f_ff3f), BINOP_AND);
            let is_r32 = b.cmp(fmt_swz, b.c_u32(fmt_default_swz(SwTypedFormat::R32Uint)), ICMP_EQ);
            let bb_r32 = b.new_bb();
            let oob_bb = b.new_bb();
            let slow_call_bb = b.new_bb();
            b.cond_br(is_r32, bb_r32, slow_call_bb);

            // Inline R32_UINT (identity swizzle, avoids `noinline` call + register spills
            // on >2^28-element `Buffer<uint>` / `RWBuffer<uint>` heaps while keeping high
            // call-site compute kernels compact).
            b.set_bb(bb_r32);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R32Uint), oob_bb);
            let coord64 = b.zext(coord, t.i64);
            let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
            let ep32 = emit_bounds_check(&b, va, coord64, byte_size, 4, oob_bb);
            let x32 = load_elem_u32(&b, ep32, 0, 32, false);
            let r32 = b.pack_read_ret(orig_retty, b.make_v4i32(x32, b.c_i32(0), b.c_i32(0), b.c_i32(1)));
            b.ret_val(r32);

            b.set_bb(oob_bb);
            let zvec = b.c_null(t.v4i32);
            let r_oob = b.pack_read_ret(orig_retty, zvec);
            b.ret_val(r_oob);

            b.set_bb(slow_call_bb);
            let slow_only_mask =
                (ALL_READ_UINT_MASK & !tbuf_format_bit(SwTypedFormat::R32Uint)) | TBUF_SWIZZLE_BIT;
            gate_fc_bits(&b, fc_mask, slow_only_mask, oob_bb);
            let (slow_vid, slow_fnty) = slow_vid_and_fnty.unwrap();
            let r = b.emit_call_val(slow_fnty, slow_vid, &[va, md, coord]);
            b.ret_val(r);
        }
        AirTbufOp::ReadS32 => {
            let va_gep = b.gep1(t.i8, ptr_i8, b.c_i64(-8));
            let va_ptr = b.bitcast(va_gep, t.i8_p1_p2);
            let va = b.load(va_ptr, t.i8_p1, 4);
            // Orig params: (tex, smp, coord, off) -> coord is param(2).
            let coord = b.param(2);
            let coord64 = b.zext(coord, t.i64);
            let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
            let fmt_swz = b.binop(fmt32, b.c_u32(0x000f_ff3f), BINOP_AND);
            let bb_r32 = b.new_bb();
            let bb_rgb32 = b.new_bb();
            let oob_bb = b.new_bb();
            let slow_call_bb = b.new_bb();
            b.switch(
                t.i32,
                fmt_swz,
                slow_call_bb,
                &[
                    (b.c_u32(fmt_default_swz(SwTypedFormat::R32Sint)), bb_r32),
                    (b.c_u32(fmt_default_swz(SwTypedFormat::R32G32B32Sint)), bb_rgb32),
                ],
            );

            // Inline R32_SINT (identity swizzle).
            b.set_bb(bb_r32);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R32Sint), oob_bb);
            let ep32 = emit_bounds_check(&b, va, coord64, byte_size, 4, oob_bb);
            let x32 = load_elem_u32(&b, ep32, 0, 32, true);
            let r32 = b.pack_read_ret(orig_retty, b.make_v4i32(x32, b.c_i32(0), b.c_i32(0), b.c_i32(1)));
            b.ret_val(r32);

            // Inline R32G32B32_SINT (identity swizzle, Apple7-9 software RGB32 fallback).
            b.set_bb(bb_rgb32);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R32G32B32Sint), oob_bb);
            let ep12 = emit_bounds_check(&b, va, coord64, byte_size, 12, oob_bb);
            let x = load_elem_u32(&b, ep12, 0, 32, true);
            let y = load_elem_u32(&b, ep12, 4, 32, true);
            let z = load_elem_u32(&b, ep12, 8, 32, true);
            let r12 = b.pack_read_ret(orig_retty, b.make_v4i32(x, y, z, b.c_i32(1)));
            b.ret_val(r12);

            b.set_bb(oob_bb);
            let zvec = b.c_null(t.v4i32);
            let r_oob = b.pack_read_ret(orig_retty, zvec);
            b.ret_val(r_oob);

            b.set_bb(slow_call_bb);
            let slow_only_mask = (ALL_READ_SINT_MASK
                & !(tbuf_format_bit(SwTypedFormat::R32Sint) | tbuf_format_bit(SwTypedFormat::R32G32B32Sint)))
                | TBUF_SWIZZLE_BIT;
            gate_fc_bits(&b, fc_mask, slow_only_mask, oob_bb);
            let (slow_vid, slow_fnty) = slow_vid_and_fnty.unwrap();
            let r = b.emit_call_val(slow_fnty, slow_vid, &[va, md, coord]);
            b.ret_val(r);
        }
        AirTbufOp::ReadF32 => {
            let va_gep = b.gep1(t.i8, ptr_i8, b.c_i64(-8));
            let va_ptr = b.bitcast(va_gep, t.i8_p1_p2);
            let va = b.load(va_ptr, t.i8_p1, 4);
            let coord = b.param(2);
            let coord64 = b.zext(coord, t.i64);
            let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
            let fmt_swz = b.binop(fmt32, b.c_u32(0x000f_ff3f), BINOP_AND);
            let bb_r32f = b.new_bb();
            let bb_rgba8 = b.new_bb();
            let bb_10a2 = b.new_bb();
            let oob_bb = b.new_bb();
            let slow_call_bb = b.new_bb();
            b.switch(
                t.i32,
                fmt_swz,
                slow_call_bb,
                &[
                    (b.c_u32(fmt_default_swz(SwTypedFormat::R32Float)), bb_r32f),
                    (b.c_u32(fmt_default_swz(SwTypedFormat::R8G8B8A8Unorm)), bb_rgba8),
                    (b.c_u32(fmt_default_swz(SwTypedFormat::R10G10B10A2Unorm)), bb_10a2),
                ],
            );

            // Inline R32_FLOAT (identity swizzle).
            b.set_bb(bb_r32f);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R32Float), oob_bb);
            let ep_f = emit_bounds_check(&b, va, coord64, byte_size, 4, oob_bb);
            let xf = load_elem_f32(&b, ep_f, 0, false);
            let f0 = b.c_f32(0.0);
            let f1 = b.c_f32(1.0);
            let r_f = b.pack_read_ret(orig_retty, b.make_v4f32(xf, f0, f0, f1));
            b.ret_val(r_f);

            // Inline R8G8B8A8_UNORM (identity swizzle, single 32-bit load).
            b.set_bb(bb_rgba8);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R8G8B8A8Unorm), oob_bb);
            let ep_8 = emit_bounds_check(&b, va, coord64, byte_size, 4, oob_bb);
            let raw8 = load_elem_u32(&b, ep_8, 0, 32, false);
            let m8 = b.c_u32(0xff);
            let inv8 = 1.0f32 / 255.0;
            let x8 = unorm_to_f32(&b, b.binop(raw8, m8, BINOP_AND), inv8);
            let y8 = unorm_to_f32(&b, b.binop(b.binop(raw8, b.c_u32(8), BINOP_LSHR), m8, BINOP_AND), inv8);
            let z8 = unorm_to_f32(&b, b.binop(b.binop(raw8, b.c_u32(16), BINOP_LSHR), m8, BINOP_AND), inv8);
            let w8 = unorm_to_f32(&b, b.binop(raw8, b.c_u32(24), BINOP_LSHR), inv8);
            let r_8 = b.pack_read_ret(orig_retty, b.make_v4f32(x8, y8, z8, w8));
            b.ret_val(r_8);

            // Inline R10G10B10A2_UNORM (identity swizzle, single 32-bit load).
            b.set_bb(bb_10a2);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R10G10B10A2Unorm), oob_bb);
            let ep_10 = emit_bounds_check(&b, va, coord64, byte_size, 4, oob_bb);
            let raw10 = load_elem_u32(&b, ep_10, 0, 32, false);
            let m10 = b.c_u32(0x3ff);
            let r10 = unorm_to_f32(&b, b.binop(raw10, m10, BINOP_AND), 1.0 / 1023.0);
            let g10 = unorm_to_f32(&b, b.binop(b.binop(raw10, b.c_u32(10), BINOP_LSHR), m10, BINOP_AND), 1.0 / 1023.0);
            let b10 = unorm_to_f32(&b, b.binop(b.binop(raw10, b.c_u32(20), BINOP_LSHR), m10, BINOP_AND), 1.0 / 1023.0);
            let a10 = unorm_to_f32(&b, b.binop(raw10, b.c_u32(30), BINOP_LSHR), 1.0 / 3.0);
            let r_10 = b.pack_read_ret(orig_retty, b.make_v4f32(r10, g10, b10, a10));
            b.ret_val(r_10);

            b.set_bb(oob_bb);
            let zvec = b.c_null(t.v4f32);
            let r_oob = b.pack_read_ret(orig_retty, zvec);
            b.ret_val(r_oob);

            b.set_bb(slow_call_bb);
            let slow_only_mask = (ALL_READ_F32_MASK
                & !(tbuf_format_bit(SwTypedFormat::R32Float)
                    | tbuf_format_bit(SwTypedFormat::R8G8B8A8Unorm)
                    | tbuf_format_bit(SwTypedFormat::R10G10B10A2Unorm)))
                | TBUF_SWIZZLE_BIT;
            gate_fc_bits(&b, fc_mask, slow_only_mask, oob_bb);
            let (slow_vid, slow_fnty) = slow_vid_and_fnty.unwrap();
            let r = b.emit_call_val(slow_fnty, slow_vid, &[va, md, coord]);
            b.ret_val(r);
        }
        AirTbufOp::WriteU32 => {
            let va_gep = b.gep1(t.i8, ptr_i8, b.c_i64(-8));
            let va_ptr = b.bitcast(va_gep, t.i8_p1_p2);
            let va = b.load(va_ptr, t.i8_p1, 4);
            let coord = b.param(1);
            let val = b.param(2);
            let coord64 = b.zext(coord, t.i64);
            let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
            let bb_r32 = b.new_bb();
            let bb_r16 = b.new_bb();
            let done_bb = b.new_bb();
            let slow_call_bb = b.new_bb();
            b.switch(
                t.i32,
                fmt,
                slow_call_bb,
                &[
                    (b.c_u32(SwTypedFormat::R32Uint as u32), bb_r32),
                    (b.c_u32(SwTypedFormat::R16Uint as u32), bb_r16),
                ],
            );

            b.set_bb(bb_r32);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R32Uint), done_bb);
            let ep_32 = emit_bounds_check(&b, va, coord64, byte_size, 4, done_bb);
            let x32 = b.extractelt(val, b.c_i32(0));
            store_elem_int(&b, ep_32, 0, x32, 32);
            b.ret_void();

            b.set_bb(bb_r16);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R16Uint), done_bb);
            let ep_16 = emit_bounds_check(&b, va, coord64, byte_size, 2, done_bb);
            let x16 = saturate_int(&b, b.extractelt(val, b.c_i32(0)), 16, false);
            store_elem_int(&b, ep_16, 0, x16, 16);
            b.ret_void();

            b.set_bb(done_bb);
            b.ret_void();

            b.set_bb(slow_call_bb);
            let slow_only_mask = ALL_WRITE_UINT_MASK
                & !(tbuf_format_bit(SwTypedFormat::R32Uint) | tbuf_format_bit(SwTypedFormat::R16Uint));
            gate_fc_bits(&b, fc_mask, slow_only_mask, done_bb);
            let (slow_vid, slow_fnty) = slow_vid_and_fnty.unwrap();
            b.emit_call_void(slow_fnty, slow_vid, &[va, md, coord, val]);
            b.ret_void();
        }
        AirTbufOp::WriteS32 => {
            let va_gep = b.gep1(t.i8, ptr_i8, b.c_i64(-8));
            let va_ptr = b.bitcast(va_gep, t.i8_p1_p2);
            let va = b.load(va_ptr, t.i8_p1, 4);
            let coord = b.param(1);
            let val = b.param(2);
            let is_r32 = b.cmp(fmt, b.c_u32(SwTypedFormat::R32Sint as u32), ICMP_EQ);
            let bb_r32 = b.new_bb();
            let done_bb = b.new_bb();
            let slow_call_bb = b.new_bb();
            b.cond_br(is_r32, bb_r32, slow_call_bb);

            b.set_bb(bb_r32);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R32Sint), done_bb);
            let c64 = b.zext(coord, t.i64);
            let bs = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
            let ep = emit_bounds_check(&b, va, c64, bs, 4, done_bb);
            let x = b.extractelt(val, b.c_i32(0));
            store_elem_int(&b, ep, 0, x, 32);
            b.ret_void();

            b.set_bb(done_bb);
            b.ret_void();

            b.set_bb(slow_call_bb);
            let slow_only_mask = ALL_WRITE_SINT_MASK & !tbuf_format_bit(SwTypedFormat::R32Sint);
            gate_fc_bits(&b, fc_mask, slow_only_mask, done_bb);
            let (slow_vid, slow_fnty) = slow_vid_and_fnty.unwrap();
            b.emit_call_void(slow_fnty, slow_vid, &[va, md, coord, val]);
            b.ret_void();
        }
        AirTbufOp::WriteF32 => {
            let va_gep = b.gep1(t.i8, ptr_i8, b.c_i64(-8));
            let va_ptr = b.bitcast(va_gep, t.i8_p1_p2);
            let va = b.load(va_ptr, t.i8_p1, 4);
            let coord = b.param(1);
            let val = b.param(2);
            let is_r32 = b.cmp(fmt, b.c_u32(SwTypedFormat::R32Float as u32), ICMP_EQ);
            let bb_r32 = b.new_bb();
            let done_bb = b.new_bb();
            let slow_call_bb = b.new_bb();
            b.cond_br(is_r32, bb_r32, slow_call_bb);

            b.set_bb(bb_r32);
            gate_fc_bits(&b, fc_mask, tbuf_format_bit(SwTypedFormat::R32Float), done_bb);
            let c64 = b.zext(coord, t.i64);
            let bs = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
            let ep = emit_bounds_check(&b, va, c64, bs, 4, done_bb);
            let x = b.extractelt(val, b.c_i32(0));
            store_elem_f32(&b, ep, 0, x, false);
            b.ret_void();

            b.set_bb(done_bb);
            b.ret_void();

            b.set_bb(slow_call_bb);
            let slow_only_mask = ALL_WRITE_F32_MASK & !tbuf_format_bit(SwTypedFormat::R32Float);
            gate_fc_bits(&b, fc_mask, slow_only_mask, done_bb);
            let (slow_vid, slow_fnty) = slow_vid_and_fnty.unwrap();
            b.emit_call_void(slow_fnty, slow_vid, &[va, md, coord, val]);
            b.ret_void();
        }
        AirTbufOp::Atomic { .. } => {
            // Orig params: (tex, coord, val_v4i32, ord, scope) -> returns <4 x i32>.
            // D3D12 typed UAV atomics are only defined on R32_UINT / R32_SINT (4 bytes/elem).
            // `air.atomic.global.*` requires compile-time constant memory order (0 = relaxed),
            // device scope (2 = memory_scope_device), sync (0), and `i1 true`.
            let oob_bb = b.new_bb();
            let va_gep = b.gep1(t.i8, ptr_i8, b.c_i64(-8));
            let va_ptr = b.bitcast(va_gep, t.i8_p1_p2);
            let va = b.load(va_ptr, t.i8_p1, 4);
            let coord = b.param(1);
            let val_vec = b.param(2);
            let coord64 = b.zext(coord, t.i64);
            let byte_size = b.binop(md, b.c_i64(0xffff_ffff), BINOP_AND);
            let ep = emit_bounds_check(&b, va, coord64, byte_size, 4, oob_bb);
            let p32 = b.bitcast(ep, t.i32_p1);
            let scalar_val = b.extractelt(val_vec, b.c_i32(0));
            let (ag_vid, ag_fnty) = atomic_global_vid_and_fnty.unwrap();
            let c0 = b.c_i32(0);
            let c_scope_dev = b.c_i32(2);
            let c_true = b.c_i1(true);
            let old = b.emit_call_val(
                ag_fnty,
                ag_vid,
                &[p32, scalar_val, c0, c_scope_dev, c0, c_true],
            );
            let res = b.make_v4i32(old, c0, c0, c0);
            b.ret_val(res);
            b.set_bb(oob_bb);
            let z = b.c_null(t.v4i32);
            b.ret_val(z);
        }
    }

    b.finish(w, mw)
}

// ---------------------------------------------------------------------------
// Main LLVM Bitcode v2 AIR rewriter entry point
// ---------------------------------------------------------------------------

/// Rewrites a raw LLVM Bitcode v2 AIR module (`BC\xC0\xDE`), inserting zero instructions into
/// existing functions and appending internal software typed-buffer fallback helpers for all
/// `texture_buffer_1d` operations found.
pub fn rewrite_air_bitcode(bitcode: &[u8]) -> Option<Vec<u8>> {
    rewrite_air_bitcode_with_fc(bitcode, TBUF_DEFAULT_READ_FC_INDEX, TBUF_DEFAULT_WRITE_FC_INDEX)
        .map(|r| r.bytes)
}

fn bytes_as_u64s(s: &[u8]) -> Vec<u64> {
    s.iter().map(|&b| b as u64).collect()
}

fn rewrite_air_bitcode_with_fc(
    bitcode: &[u8],
    read_fc_idx: u16,
    write_fc_idx: u16,
) -> Option<RewrittenAir> {
    if bitcode.get(0..4)? != b"BC\xC0\xDE" {
        return None;
    }

    // 1. Parse top-level blocks (`IDENTIFICATION`, `MODULE`, `SYMTAB`, `STRTAB`).
    let mut b = Bits { data: bitcode, pos: 32 };
    let mut top_blocks = Vec::new();
    let mut blockinfo: HashMap<u64, Vec<Abbrev>> = HashMap::new();
    let mut strtab_bytes: Option<Vec<u8>> = None;
    let mut mod_idx: Option<usize> = None;

    while !b.at_end() {
        match b.read(2)? {
            1 => {
                let id = b.vbr(8)?;
                let w = b.vbr(4)? as u32;
                b.align32();
                let words = b.read(32)? as usize;
                let sstart = b.pos;
                let send = sstart.checked_add(words * 32)?;
                if send > bitcode.len() * 8 || w < 2 {
                    return None;
                }
                let raw = &bitcode[sstart / 8..send / 8];
                b.pos = send;
                if id == BLOCKINFO {
                    parse_blockinfo(bitcode, sstart, send, w, &mut blockinfo)?;
                } else if id == STRTAB_BLOCK {
                    strtab_bytes = parse_strtab(bitcode, sstart, send, w);
                } else if id == MODULE_BLOCK {
                    mod_idx = Some(top_blocks.len());
                }
                top_blocks.push(TopBlock::Subblock { id, w, bit_start: sstart, bit_end: send, raw });
            }
            _ => return None,
        }
    }

    let TopBlock::Subblock { w: mw, bit_start: m_start, bit_end: m_end, .. } =
        top_blocks.get(mod_idx?)?;
    let (mw, m_start, m_end) = (*mw, *m_start, *m_end);
    let mut strtab = strtab_bytes?;

    // 2. Parse `MODULE_BLOCK` items (absorbing nested `BLOCKINFO` if present).
    let mut m_items = Vec::new();
    {
        let mut mb = Bits { data: bitcode, pos: m_start };
        let mut mab = blockinfo.get(&MODULE_BLOCK).cloned().unwrap_or_default();
        while mb.pos < m_end {
            match mb.read(mw)? {
                0 => {
                    mb.align32();
                    break;
                }
                1 => {
                    let sbid = mb.vbr(8)?;
                    let sw = mb.vbr(4)? as u32;
                    mb.align32();
                    let words = mb.read(32)? as usize;
                    let sstart = mb.pos;
                    let send = sstart.checked_add(words * 32)?;
                    if send > m_end || sw < 2 {
                        return None;
                    }
                    let raw = &bitcode[sstart / 8..send / 8];
                    mb.pos = send;
                    if sbid == BLOCKINFO {
                        parse_blockinfo(bitcode, sstart, send, sw, &mut blockinfo)?;
                        mab = blockinfo.get(&MODULE_BLOCK).cloned().unwrap_or_default();
                    }
                    m_items.push(BlockItem::Subblock { id: sbid, w: sw, bit_start: sstart, bit_end: send, raw });
                }
                2 => mab.push(read_define_abbrev(&mut mb)?),
                3 => {
                    let code = mb.vbr(6)?;
                    let n = mb.vbr(6)?;
                    let mut ops = Vec::with_capacity(n.min(4096) as usize);
                    for _ in 0..n {
                        ops.push(mb.vbr(6)?);
                    }
                    m_items.push(BlockItem::Record(code, ops));
                }
                id => {
                    let a = mab.get(id as usize - 4)?.clone();
                    let (code, ops) = read_abbrev_record(&mut mb, &a)?;
                    m_items.push(BlockItem::Record(code, ops));
                }
            }
        }
    }

    // 3. Extract `MODULE_CODE_VERSION` (must be 2 for AIR 2.9 STRTAB), `TYPE_BLOCK_NEW`,
    //    `PARAMATTR_GROUP_BLOCK`, `PARAMATTR_BLOCK`, `MODULE_CODE_SECTIONNAME`, and `METADATA_BLOCK`.
    let mut version = 1u64;
    let mut type_records = None;
    let mut type_block_idx = None;
    let mut pa_grp_records: Vec<(u64, Vec<u64>)> = Vec::new();
    let mut pa_grp_block_idx: Option<usize> = None;
    let mut pa_records: Vec<(u64, Vec<u64>)> = Vec::new();
    let mut pa_block_idx: Option<usize> = None;
    let mut md_block_idx: Option<usize> = None;
    let mut md_records: Option<Vec<(u64, Vec<u64>)>> = None;
    let mut section_count = 0u64;
    let mut existing_fc_section_idx: Option<u64> = None;
    let mut has_vst_block = false;
    for (idx, it) in m_items.iter().enumerate() {
        match it {
            BlockItem::Record(MODULE_CODE_VERSION, ops) => {
                if let Some(&v) = ops.first() {
                    version = v;
                }
            }
            BlockItem::Record(MODULE_CODE_SECTIONNAME, ops) => {
                section_count += 1;
                if ops.len() == b"air.fc_initializer".len()
                    && ops.iter().zip(b"air.fc_initializer").all(|(&o, &c)| o == c as u64)
                {
                    existing_fc_section_idx = Some(section_count);
                }
            }
            BlockItem::Subblock { id: TYPE_BLOCK_NEW, w, bit_start, bit_end, .. } => {
                let init = blockinfo.get(&TYPE_BLOCK_NEW).map_or(&[][..], Vec::as_slice);
                let items = parse_block_items(bitcode, *bit_start, *bit_end, *w, init)?;
                let mut recs = Vec::with_capacity(items.len());
                for item in items {
                    if let BlockItem::Record(c, o) = item {
                        recs.push((c, o));
                    } else {
                        return None;
                    }
                }
                type_records = Some(recs);
                type_block_idx = Some(idx);
            }
            BlockItem::Subblock { id: PARAMATTR_GROUP_BLOCK, w, bit_start, bit_end, .. } => {
                let init = blockinfo.get(&PARAMATTR_GROUP_BLOCK).map_or(&[][..], Vec::as_slice);
                let items = parse_block_items(bitcode, *bit_start, *bit_end, *w, init)?;
                for item in items {
                    if let BlockItem::Record(c, o) = item {
                        pa_grp_records.push((c, o));
                    } else {
                        return None;
                    }
                }
                pa_grp_block_idx = Some(idx);
            }
            BlockItem::Subblock { id: PARAMATTR_BLOCK, w, bit_start, bit_end, .. } => {
                let init = blockinfo.get(&PARAMATTR_BLOCK).map_or(&[][..], Vec::as_slice);
                let items = parse_block_items(bitcode, *bit_start, *bit_end, *w, init)?;
                for item in items {
                    if let BlockItem::Record(c, o) = item {
                        pa_records.push((c, o));
                    } else {
                        return None;
                    }
                }
                pa_block_idx = Some(idx);
            }
            BlockItem::Subblock { id: METADATA_BLOCK, w, bit_start, bit_end, .. } => {
                let init = blockinfo.get(&METADATA_BLOCK).map_or(&[][..], Vec::as_slice);
                let items = parse_block_items(bitcode, *bit_start, *bit_end, *w, init)?;
                let mut recs = Vec::with_capacity(items.len());
                for item in items {
                    if let BlockItem::Record(c, o) = item {
                        recs.push((c, o));
                    } else {
                        return None;
                    }
                }
                md_records = Some(recs);
                md_block_idx = Some(idx);
            }
            BlockItem::Subblock { id: VALUE_SYMTAB_BLOCK, .. } => {
                has_vst_block = true;
            }
            _ => {}
        }
    }
    if version != 2 {
        return None;
    }
    let mut tt = TypeTable::from_records(type_records?);
    let type_block_idx = type_block_idx?;
    let md_block_idx = md_block_idx?;
    let orig_md_records = md_records?;

    // Append function attribute groups & parameter-attribute list entries:
    // - slow read helpers:  `cold noinline nounwind readonly willreturn`
    // - slow write helpers: `cold noinline nounwind willreturn`
    // - read/width wrappers: `alwaysinline nounwind readonly willreturn`
    // - write/fence/atomic wrappers: `alwaysinline nounwind willreturn`
    // - air.is_function_constant_defined: `nounwind readnone willreturn`
    let mut next_grp_id = pa_grp_records
        .iter()
        .filter(|(c, _)| *c == PARAMATTR_GRP_CODE_ENTRY)
        .filter_map(|(_, o)| o.first().copied())
        .max()
        .unwrap_or(0)
        + 1;
    let mut push_fn_attr_group = |attrs: &[u64]| -> u64 {
        let grp_id = next_grp_id;
        next_grp_id += 1;
        let mut rec = Vec::with_capacity(2 + attrs.len() * 2);
        rec.push(grp_id);
        rec.push(0xffff_ffff);
        for &a in attrs {
            rec.push(0);
            rec.push(a);
        }
        pa_grp_records.push((PARAMATTR_GRP_CODE_ENTRY, rec));
        pa_records.push((PARAMATTR_CODE_ENTRY, vec![grp_id]));
        pa_records.len() as u64
    };
    let slow_read_paramattr_idx = push_fn_attr_group(&[
        ATTR_NOINLINE,
        ATTR_NOUNWIND,
        ATTR_READONLY,
        ATTR_COLD,
        ATTR_WILLRETURN,
    ]);
    let slow_write_paramattr_idx =
        push_fn_attr_group(&[ATTR_NOINLINE, ATTR_NOUNWIND, ATTR_COLD, ATTR_WILLRETURN]);
    let wrap_read_paramattr_idx =
        push_fn_attr_group(&[ATTR_ALWAYSINLINE, ATTR_NOUNWIND, ATTR_READONLY, ATTR_WILLRETURN]);
    let wrap_mut_paramattr_idx =
        push_fn_attr_group(&[ATTR_ALWAYSINLINE, ATTR_NOUNWIND, ATTR_WILLRETURN]);
    let is_fc_def_paramattr_idx =
        push_fn_attr_group(&[ATTR_NOUNWIND, ATTR_READNONE, ATTR_WILLRETURN]);

    // 4. Build module ValueList, find declared `@air.*texture_buffer_1d*` intrinsics and existing
    //    `@air.atomic.global.*` / `@air.is_function_constant_defined` declarations, and locate
    //    defined function parameters.
    let mut module_val_types: Vec<ValTy> = Vec::new();
    let mut tbuf_intrinsics: HashMap<u64, AirTbufOp> = HashMap::new();
    let mut existing_fn_by_name: HashMap<String, (u64, u64)> = HashMap::new(); // name -> (vid, fnty)
    let mut fn_decl_info: HashMap<u64, (u64, u64, Vec<u64>)> = HashMap::new(); // vid -> (fnty, retty, params)
    let mut defined_fn_vids: Vec<u64> = Vec::new();
    let mut defined_fn_params: Vec<Vec<u64>> = Vec::new();
    let mut first_fn_block_idx: Option<usize> = None;
    let mut last_mod_val_idx: Option<usize> = None;

    for (idx, it) in m_items.iter().enumerate() {
        match it {
            BlockItem::Record(rc, ops) => match *rc {
                MODULE_CODE_GLOBALVAR => {
                    // v2: [strtab_off, strtab_sz, type, isconst, initid, linkage, ...]
                    let tid = *ops.get(2)?;
                    let flags = ops.get(3).copied().unwrap_or(0);
                    let is_explicit = (flags & 2) != 0;
                    let addrspace = flags >> 2;
                    module_val_types.push(if is_explicit { ValTy::Ptr(tid, addrspace) } else { ValTy::Known(tid) });
                    last_mod_val_idx = Some(idx);
                }
                MODULE_CODE_FUNCTION => {
                    // v2: [strtab_off, strtab_sz, fnty, cc, isproto, linkage, ...]
                    let soff = *ops.first()? as usize;
                    let slen = *ops.get(1)? as usize;
                    let fnty = *ops.get(2)?;
                    let isproto = *ops.get(4)?;
                    let vid = module_val_types.len() as u64;
                    let (retty, params) = tt.get_fn_sig(fnty)?;
                    let name = std::str::from_utf8(strtab.get(soff..soff.checked_add(slen)?)?).ok()?;
                    if !name.is_empty() {
                        existing_fn_by_name.insert(name.to_string(), (vid, fnty));
                        if let Some(op) = AirTbufOp::parse(name) {
                            tbuf_intrinsics.insert(vid, op);
                        }
                    }
                    fn_decl_info.insert(vid, (fnty, retty, params.clone()));
                    module_val_types.push(ValTy::Known(fnty));
                    if isproto == 0 {
                        defined_fn_vids.push(vid);
                        defined_fn_params.push(params);
                    }
                    last_mod_val_idx = Some(idx);
                }
                MODULE_CODE_ALIAS | MODULE_CODE_ALIAS_OLD | MODULE_CODE_IFUNC => {
                    let tid = *ops.get(2)?;
                    module_val_types.push(ValTy::Known(tid));
                    last_mod_val_idx = Some(idx);
                }
                _ => {}
            },
            BlockItem::Subblock { id: CONSTANTS_BLOCK, w, bit_start, bit_end, .. } => {
                // Only count module constants occurring BEFORE the first FUNCTION_BLOCK.
                if first_fn_block_idx.is_none() {
                    let init = blockinfo.get(&CONSTANTS_BLOCK).map_or(&[][..], Vec::as_slice);
                    let mut dummy = Vec::new();
                    parse_and_remap_fn_constants(bitcode, *bit_start, *bit_end, *w, init, 0, 0, &mut dummy)?;
                    module_val_types.extend(dummy);
                    last_mod_val_idx = Some(idx);
                }
            }
            BlockItem::Subblock { id: FUNCTION_BLOCK, .. } => {
                if first_fn_block_idx.is_none() {
                    first_fn_block_idx = Some(idx);
                }
            }
            _ => {}
        }
    }

    if tbuf_intrinsics.is_empty() {
        return None;
    }
    let first_fn_block_idx = first_fn_block_idx?;
    let insert_mod_vals_idx = first_fn_block_idx.min(md_block_idx);
    if last_mod_val_idx.is_some_and(|l| l >= insert_mod_vals_idx) {
        // Module-level values appearing after METADATA_BLOCK/FUNCTION_BLOCK would shift IDs.
        return None;
    }
    let orig_m = module_val_types.len() as u64;

    // 5. Pass 1 over every defined `FUNCTION_BLOCK`: discover which `(AirTbufOp, ptr_tid)`
    //    wrapper helpers are actually called with tracked `addrspace(2)` descriptor pointers.
    let mut needed_wrappers: Vec<(AirTbufOp, u64, u64)> = Vec::new(); // (op, ptr_tid, orig_callee_vid)
    let mut needed_wrapper_set: HashSet<(AirTbufOp, u64)> = HashSet::new();
    let mut fn_def_cursor = 0usize;

    for it in &m_items {
        let &BlockItem::Subblock { id: FUNCTION_BLOCK, w: fw, bit_start, bit_end, .. } = it else {
            continue;
        };
        let params = defined_fn_params.get(fn_def_cursor)?;
        fn_def_cursor += 1;
        let mut val_types = module_val_types.clone();
        for &p in params {
            val_types.push(ValTy::Known(p));
        }
        let init = blockinfo.get(&FUNCTION_BLOCK).map_or(&[][..], Vec::as_slice);
        let fitems = parse_block_items(bitcode, bit_start, bit_end, fw, init)?;
        let mut tex_load_ptr = HashMap::new();
        let mut rewrites = Vec::new();
        for (iidx, fi) in fitems.into_iter().enumerate() {
            match fi {
                BlockItem::Subblock { id: CONSTANTS_BLOCK, w: cw, bit_start: cs, bit_end: ce, .. } => {
                    let cinit = blockinfo.get(&CONSTANTS_BLOCK).map_or(&[][..], Vec::as_slice);
                    parse_and_remap_fn_constants(bitcode, cs, ce, cw, cinit, orig_m, 0, &mut val_types)?;
                }
                BlockItem::Subblock { id: USELIST_BLOCK, .. } => return None,
                BlockItem::Subblock { .. } => {}
                BlockItem::Record(code, mut ops) => {
                    let cur = val_types.len() as u64;
                    process_fn_instruction(
                        iidx,
                        code,
                        &mut ops,
                        cur,
                        orig_m,
                        0,
                        &tt,
                        &mut val_types,
                        &tbuf_intrinsics,
                        &mut tex_load_ptr,
                        &mut rewrites,
                        None,
                    )?;
                }
            }
        }
        for rw in rewrites {
            if needed_wrapper_set.insert((rw.op, rw.tex_tid)) {
                needed_wrappers.push((rw.op, rw.tex_tid, rw.orig_callee_vid));
            }
        }
    }

    if needed_wrappers.is_empty() {
        return None;
    }

    // 6. Plan all new module globals, functions, and constants (inserted at
    //    `insert_mod_vals_idx`, BEFORE `METADATA_BLOCK` and `FUNCTION_BLOCK`, getting value IDs
    //    `orig_m .. orig_m + delta`).
    let t = CommonTypes::intern_all(&mut tt);

    let need_read_fc = needed_wrappers.iter().any(|(op, _, _)| !op.uses_write_fc());
    let need_write_fc = needed_wrappers.iter().any(|(op, _, _)| op.uses_write_fc());
    let (emit_fc_section, fc_section_idx) = match existing_fc_section_idx {
        Some(idx) => (false, idx),
        None => (true, section_count + 1),
    };

    struct NewModGv {
        fc_name: &'static str,
        gv_name: String,
        fc_index: u16,
        vid: u64,
        idx_const_vid: u64,
    }

    let mut next_vid = orig_m;
    let mut new_gvs: Vec<NewModGv> = Vec::with_capacity(2);
    let read_gv_vid = if need_read_fc {
        let vid = next_vid;
        next_vid += 1;
        new_gvs.push(NewModGv {
            fc_name: TBUF_READ_MASK_FC_NAME,
            gv_name: format!("{TBUF_READ_MASK_FC_NAME}.MTL_FC_INIT_{read_fc_idx}_m"),
            fc_index: read_fc_idx,
            vid,
            idx_const_vid: 0, // filled after new_fns
        });
        Some(vid)
    } else {
        None
    };
    let write_gv_vid = if need_write_fc {
        let vid = next_vid;
        next_vid += 1;
        new_gvs.push(NewModGv {
            fc_name: TBUF_WRITE_MASK_FC_NAME,
            gv_name: format!("{TBUF_WRITE_MASK_FC_NAME}.MTL_FC_INIT_{write_fc_idx}_m"),
            fc_index: write_fc_idx,
            vid,
            idx_const_vid: 0, // filled after new_fns
        });
        Some(vid)
    } else {
        None
    };

    enum NewModFn {
        DeclIsFcDefined {
            name: String,
            fnty: u64,
        },
        DeclAtomicGlobal {
            name: String,
            fnty: u64,
        },
        SlowReadInt {
            name: String,
            fnty: u64,
            ret_struct_ty: u64,
            fc: FcHandle,
        },
        SlowReadF32 {
            name: String,
            fnty: u64,
            ret_struct_ty: u64,
            fc: FcHandle,
        },
        SlowWriteInt {
            name: String,
            fnty: u64,
            fc: FcHandle,
        },
        SlowWriteF32 {
            name: String,
            fnty: u64,
            fc: FcHandle,
        },
        Wrapper {
            name: String,
            fnty: u64,
            op: AirTbufOp,
            tex_tid: u64,
            orig_retty: u64,
            orig_callee_vid: u64,
            orig_callee_fnty: u64,
            orig_param_count: usize,
            slow_vid_and_fnty: Option<(u64, u64)>,
            atomic_global_vid_and_fnty: Option<(u64, u64)>,
            fc: FcHandle,
        },
    }

    let mut new_fns: Vec<NewModFn> = Vec::new();
    let new_fn_base_vid = next_vid;

    let (is_fc_def_vid, is_fc_def_fnty) =
        if let Some(&(evid, efnty)) = existing_fn_by_name.get("air.is_function_constant_defined") {
            (evid, efnty)
        } else {
            let vid = next_vid;
            next_vid += 1;
            let fnty = tt.func(t.i1, &[t.i8_p2]);
            new_fns.push(NewModFn::DeclIsFcDefined {
                name: "air.is_function_constant_defined".into(),
                fnty,
            });
            (vid, fnty)
        };
    let read_fc = read_gv_vid.map(|gv_vid| FcHandle { gv_vid, is_fc_def_vid, is_fc_def_fnty });
    let write_fc = write_gv_vid.map(|gv_vid| FcHandle { gv_vid, is_fc_def_vid, is_fc_def_fnty });

    let mut slow_map: HashMap<&'static str, (u64, u64)> = HashMap::new(); // slow_name -> (vid, fnty)
    let mut atomic_global_map: HashMap<String, (u64, u64)> = HashMap::new();
    let mut helper_map: HashMap<(AirTbufOp, u64), (u64, u64)> = HashMap::new(); // (op, ptr_tid) -> (vid, fnty)

    // 6a. Ensure needed slow helpers and `@air.atomic.global.*` declarations exist.
    for &(op, _ptr_tid, orig_callee_vid) in &needed_wrappers {
        let (_, orig_retty, _) = fn_decl_info.get(&orig_callee_vid)?.clone();
        if let Some(sname) = op.slow_helper_name() {
            // Unify ReadU32 & ReadS32 into one slow int reader (same for WriteU32 & WriteS32).
            let canonical_name = match op {
                AirTbufOp::ReadU32 | AirTbufOp::ReadS32 => "__port_tbuf_read_int_slow",
                AirTbufOp::WriteU32 | AirTbufOp::WriteS32 => "__port_tbuf_write_int_slow",
                _ => sname,
            };
            if !slow_map.contains_key(canonical_name) {
                let vid = next_vid;
                next_vid += 1;
                match op {
                    AirTbufOp::ReadU32 | AirTbufOp::ReadS32 => {
                        let fnty = tt.func(orig_retty, &[t.i8_p1, t.i64, t.i32]);
                        new_fns.push(NewModFn::SlowReadInt {
                            name: canonical_name.into(),
                            fnty,
                            ret_struct_ty: orig_retty,
                            fc: read_fc?,
                        });
                        slow_map.insert(canonical_name, (vid, fnty));
                    }
                    AirTbufOp::ReadF32 => {
                        let fnty = tt.func(orig_retty, &[t.i8_p1, t.i64, t.i32]);
                        new_fns.push(NewModFn::SlowReadF32 {
                            name: canonical_name.into(),
                            fnty,
                            ret_struct_ty: orig_retty,
                            fc: read_fc?,
                        });
                        slow_map.insert(canonical_name, (vid, fnty));
                    }
                    AirTbufOp::WriteU32 | AirTbufOp::WriteS32 => {
                        let fnty = tt.func(t.void, &[t.i8_p1, t.i64, t.i32, t.v4i32]);
                        new_fns.push(NewModFn::SlowWriteInt {
                            name: canonical_name.into(),
                            fnty,
                            fc: write_fc?,
                        });
                        slow_map.insert(canonical_name, (vid, fnty));
                    }
                    AirTbufOp::WriteF32 => {
                        let fnty = tt.func(t.void, &[t.i8_p1, t.i64, t.i32, t.v4f32]);
                        new_fns.push(NewModFn::SlowWriteF32 {
                            name: canonical_name.into(),
                            fnty,
                            fc: write_fc?,
                        });
                        slow_map.insert(canonical_name, (vid, fnty));
                    }
                    _ => {}
                }
            }
        } else if let AirTbufOp::Atomic { kind, signed } = op {
            let ag_name = kind.air_global_name(signed);
            if !atomic_global_map.contains_key(&ag_name) {
                if let Some(&(evid, efnty)) = existing_fn_by_name.get(&ag_name) {
                    atomic_global_map.insert(ag_name, (evid, efnty));
                } else {
                    let vid = next_vid;
                    next_vid += 1;
                    let fnty = tt.func(t.i32, &[t.i32_p1, t.i32, t.i32, t.i32, t.i32, t.i1]);
                    new_fns.push(NewModFn::DeclAtomicGlobal { name: ag_name.clone(), fnty });
                    atomic_global_map.insert(ag_name, (vid, fnty));
                }
            }
        }
    }

    // 6b. Create wrapper function for each distinct `(op, tex_tid)`.
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for &(op, tex_tid_key, orig_callee_vid) in &needed_wrappers {
        let (orig_fnty, orig_retty, orig_params) = fn_decl_info.get(&orig_callee_vid)?.clone();
        let tex_tid = *orig_params.first()?;
        let ptr_tid = tt.ptr(tex_tid, 2);
        let mut wrap_params = orig_params.clone();
        wrap_params[0] = ptr_tid;
        let wrap_fnty = tt.func(orig_retty, &wrap_params);
        let base_name = op.helper_name();
        let cnt = name_counts.entry(base_name.clone()).or_insert(0);
        let name = if *cnt == 0 {
            base_name
        } else {
            format!("{base_name}_{}", *cnt)
        };
        *cnt += 1;

        let slow_vid_and_fnty = op.slow_helper_name().and_then(|s| {
            let key = match op {
                AirTbufOp::ReadU32 | AirTbufOp::ReadS32 => "__port_tbuf_read_int_slow",
                AirTbufOp::WriteU32 | AirTbufOp::WriteS32 => "__port_tbuf_write_int_slow",
                _ => s,
            };
            slow_map.get(key).copied()
        });
        let atomic_global_vid_and_fnty = if let AirTbufOp::Atomic { kind, signed } = op {
            let ag_name = kind.air_global_name(signed);
            atomic_global_map.get(&ag_name).copied()
        } else {
            None
        };
        let fc = if op.uses_write_fc() { write_fc? } else { read_fc? };

        let vid = next_vid;
        next_vid += 1;
        new_fns.push(NewModFn::Wrapper {
            name,
            fnty: wrap_fnty,
            op,
            tex_tid,
            orig_retty,
            orig_callee_vid,
            orig_callee_fnty: orig_fnty,
            orig_param_count: orig_params.len(),
            slow_vid_and_fnty,
            atomic_global_vid_and_fnty,
            fc,
        });
        helper_map.insert((op, tex_tid_key), (vid, wrap_fnty));
    }

    // 6c. Assign module constant IDs for `i64 undef` (globalvar initializer) and `i32 fc_index`
    //     (referenced by `!air.function_constants` METADATA_VALUE entries).
    let undef_i64_vid = next_vid;
    next_vid += 1;
    for gv in &mut new_gvs {
        gv.idx_const_vid = next_vid;
        next_vid += 1;
    }

    let new_m = next_vid;
    let delta = new_m - orig_m;

    // Append new global and function names to `strtab` and record `(off, len)`.
    let mut new_gv_strtab: Vec<(usize, usize)> = Vec::with_capacity(new_gvs.len());
    for gv in &new_gvs {
        let off = strtab.len();
        strtab.extend_from_slice(gv.gv_name.as_bytes());
        new_gv_strtab.push((off, gv.gv_name.len()));
    }
    let mut new_fn_strtab: Vec<(usize, usize)> = Vec::with_capacity(new_fns.len());
    for nf in &new_fns {
        let nm = match nf {
            NewModFn::DeclIsFcDefined { name, .. }
            | NewModFn::DeclAtomicGlobal { name, .. }
            | NewModFn::SlowReadInt { name, .. }
            | NewModFn::SlowReadF32 { name, .. }
            | NewModFn::SlowWriteInt { name, .. }
            | NewModFn::SlowWriteF32 { name, .. }
            | NewModFn::Wrapper { name, .. } => name.as_str(),
        };
        let off = strtab.len();
        strtab.extend_from_slice(nm.as_bytes());
        new_fn_strtab.push((off, nm.len()));
    }

    // 6d. Prepare updated module-level `METADATA_BLOCK` records with `!air.function_constants`
    //     entries FIRST so we know `orig_md_count` and `md_delta` for remapping any function-local
    //     `METADATA_BLOCK` / `METADATA_ATTACHMENT_BLOCK` inside existing `FUNCTION_BLOCK`s.
    let mut kept_md_records: Vec<(u64, Vec<u64>)> = Vec::with_capacity(orig_md_records.len() + 16);
    let mut existing_fc_named_ops: Vec<u64> = Vec::new();
    let mut orig_md_count = 0u64;
    let mut md_has_strings_blob = false;
    let mut md_i = 0usize;
    while md_i < orig_md_records.len() {
        let (code, ref ops) = orig_md_records[md_i];
        match code {
            // Drop lazy metadata index records so Metal's bitcode reader parses sequentially.
            METADATA_INDEX_OFFSET | METADATA_INDEX => {
                md_i += 1;
                continue;
            }
            METADATA_NAME => {
                let is_fc_name = ops.len() == b"air.function_constants".len()
                    && ops.iter().zip(b"air.function_constants").all(|(&o, &c)| o == c as u64);
                if is_fc_name
                    && md_i + 1 < orig_md_records.len()
                    && orig_md_records[md_i + 1].0 == METADATA_NAMED_NODE
                {
                    existing_fc_named_ops.extend_from_slice(&orig_md_records[md_i + 1].1);
                    md_i += 2;
                    continue;
                }
            }
            METADATA_STRINGS => {
                md_has_strings_blob = true;
                orig_md_count += ops.first().copied()?;
            }
            METADATA_KIND | METADATA_NAMED_NODE | METADATA_ATTACHMENT | METADATA_GLOBAL_DECL_ATTACHMENT => {}
            _ => {
                orig_md_count += 1;
            }
        }
        kept_md_records.push((code, ops.clone()));
        md_i += 1;
    }

    let mut md_count = orig_md_count;
    // Append `"ulong"` + per-FC metadata tuples + `!air.function_constants` named node.
    let md_ulong_id = md_count;
    md_count += 1;
    kept_md_records.push((METADATA_STRING_OLD, bytes_as_u64s(b"ulong")));
    for gv in &new_gvs {
        let md_name_id = md_count;
        md_count += 1;
        kept_md_records.push((METADATA_STRING_OLD, bytes_as_u64s(gv.fc_name.as_bytes())));
        let md_gv_id = md_count;
        md_count += 1;
        kept_md_records.push((METADATA_VALUE, vec![t.i64_p2, gv.vid]));
        let md_idx_id = md_count;
        md_count += 1;
        kept_md_records.push((METADATA_VALUE, vec![t.i32, gv.idx_const_vid]));
        let md_node_id = md_count;
        md_count += 1;
        kept_md_records.push((
            METADATA_NODE,
            vec![md_gv_id + 1, md_ulong_id + 1, md_name_id + 1, md_idx_id + 1],
        ));
        existing_fc_named_ops.push(md_node_id);
    }
    kept_md_records.push((METADATA_NAME, bytes_as_u64s(b"air.function_constants")));
    kept_md_records.push((METADATA_NAMED_NODE, existing_fc_named_ops));
    let md_delta = md_count - orig_md_count;

    // 7. Pass 2 over every existing `FUNCTION_BLOCK`: remap value IDs by `delta`, remap
    //    function-local metadata IDs by `md_delta`, and apply in-place `CALL` rewrites!
    enum OutFnItem<'a> {
        Record(u64, Vec<u64>),
        Constants(u32, Vec<(u64, Vec<u64>)>),
        FnSymtab(u32, Vec<(u64, Vec<u64>)>),
        FnMetadata { w: u32, has_strings: bool, recs: Vec<(u64, Vec<u64>)> },
        FnMdAttachment(u32, Vec<(u64, Vec<u64>)>),
        RawSubblock { id: u64, w: u32, raw: &'a [u8] },
    }
    let mut rewritten_fns: HashMap<usize, (u32, Vec<OutFnItem>)> = HashMap::new();
    fn_def_cursor = 0;

    for (idx, it) in m_items.iter().enumerate() {
        let &BlockItem::Subblock { id: FUNCTION_BLOCK, w: fw, bit_start, bit_end, .. } = it else {
            continue;
        };
        let params = defined_fn_params.get(fn_def_cursor)?;
        fn_def_cursor += 1;
        let mut val_types = module_val_types.clone();
        for &p in params {
            val_types.push(ValTy::Known(p));
        }
        let init = blockinfo.get(&FUNCTION_BLOCK).map_or(&[][..], Vec::as_slice);
        let fitems = parse_block_items(bitcode, bit_start, bit_end, fw, init)?;
        let mut tex_load_ptr = HashMap::new();
        let mut dummy_rw = Vec::new();
        let mut out_fitems = Vec::with_capacity(fitems.len());

        for (iidx, fi) in fitems.into_iter().enumerate() {
            match fi {
                BlockItem::Subblock { id: CONSTANTS_BLOCK, w: cw, bit_start: cs, bit_end: ce, .. } => {
                    let cinit = blockinfo.get(&CONSTANTS_BLOCK).map_or(&[][..], Vec::as_slice);
                    let recs = parse_and_remap_fn_constants(
                        bitcode,
                        cs,
                        ce,
                        cw,
                        cinit,
                        orig_m,
                        delta,
                        &mut val_types,
                    )?;
                    out_fitems.push(OutFnItem::Constants(cw, recs));
                }
                BlockItem::Subblock { id: VALUE_SYMTAB_BLOCK, w: vw, bit_start: vs, bit_end: ve, .. } => {
                    let vinit = blockinfo.get(&VALUE_SYMTAB_BLOCK).map_or(&[][..], Vec::as_slice);
                    let vitems = parse_block_items(bitcode, vs, ve, vw, vinit)?;
                    let mut vrecs = Vec::with_capacity(vitems.len());
                    for vi in vitems {
                        let BlockItem::Record(vrc, mut vops) = vi else {
                            return None;
                        };
                        if vrc == VST_CODE_ENTRY && !vops.is_empty() {
                            vops[0] = remap_abs(vops[0], orig_m, delta);
                        }
                        // VST_CODE_BBENTRY (2) uses basic-block index, unchanged.
                        vrecs.push((vrc, vops));
                    }
                    out_fitems.push(OutFnItem::FnSymtab(vw, vrecs));
                }
                BlockItem::Subblock { id: METADATA_BLOCK, w: mw_fn, bit_start: ms, bit_end: me, .. } => {
                    let minit = blockinfo.get(&METADATA_BLOCK).map_or(&[][..], Vec::as_slice);
                    let mitems = parse_block_items(bitcode, ms, me, mw_fn, minit)?;
                    let mut mrecs = Vec::with_capacity(mitems.len());
                    let mut has_strings = false;
                    for mi in mitems {
                        let BlockItem::Record(mrc, mut mops) = mi else {
                            return None;
                        };
                        match mrc {
                            METADATA_INDEX_OFFSET | METADATA_INDEX => continue,
                            METADATA_STRINGS => has_strings = true,
                            METADATA_STRING_OLD => {}
                            METADATA_VALUE => {
                                if mops.len() >= 2 {
                                    mops[1] = remap_abs(mops[1], orig_m, delta);
                                }
                            }
                            METADATA_NODE | METADATA_DISTINCT_NODE => {
                                for op in &mut mops {
                                    if *op > orig_md_count {
                                        *op += md_delta;
                                    }
                                }
                            }
                            METADATA_LOCATION => {
                                // [isDistinct, line, col, scope_1based, inlinedAt_1based, ...]
                                if mops.len() >= 4 && mops[3] > orig_md_count {
                                    mops[3] += md_delta;
                                }
                                if mops.len() >= 5 && mops[4] > orig_md_count {
                                    mops[4] += md_delta;
                                }
                            }
                            _ => return None,
                        }
                        mrecs.push((mrc, mops));
                    }
                    out_fitems.push(OutFnItem::FnMetadata { w: mw_fn, has_strings, recs: mrecs });
                }
                BlockItem::Subblock {
                    id: METADATA_ATTACHMENT_BLOCK,
                    w: aw,
                    bit_start: as_bit,
                    bit_end: ae_bit,
                    ..
                } => {
                    // Instruction indices are unchanged (zero instructions inserted), while
                    // function-local metadata IDs `>= orig_md_count` shift by `+md_delta`.
                    let ainit =
                        blockinfo.get(&METADATA_ATTACHMENT_BLOCK).map_or(&[][..], Vec::as_slice);
                    let aitems = parse_block_items(bitcode, as_bit, ae_bit, aw, ainit)?;
                    let mut arecs = Vec::with_capacity(aitems.len());
                    for ai in aitems {
                        let BlockItem::Record(arc, mut aops) = ai else {
                            return None;
                        };
                        if arc == METADATA_ATTACHMENT {
                            let start = aops.len() % 2;
                            let mut k = start + 1;
                            while k < aops.len() {
                                if aops[k] >= orig_md_count {
                                    aops[k] += md_delta;
                                }
                                k += 2;
                            }
                        }
                        arecs.push((arc, aops));
                    }
                    out_fitems.push(OutFnItem::FnMdAttachment(aw, arecs));
                }
                BlockItem::Subblock { id, w: sw, raw, .. } => {
                    out_fitems.push(OutFnItem::RawSubblock { id, w: sw, raw });
                }
                BlockItem::Record(code, mut ops) => {
                    let cur = val_types.len() as u64;
                    process_fn_instruction(
                        iidx,
                        code,
                        &mut ops,
                        cur,
                        orig_m,
                        delta,
                        &tt,
                        &mut val_types,
                        &tbuf_intrinsics,
                        &mut tex_load_ptr,
                        &mut dummy_rw,
                        Some(&helper_map),
                    )?;
                    out_fitems.push(OutFnItem::Record(code, ops));
                }
            }
        }
        rewritten_fns.insert(idx, (fw, out_fitems));
    }

    // 8. Re-emit the complete LLVM Bitcode v2 module!
    let mut w = W::default();
    w.out.extend_from_slice(b"BC\xC0\xDE");
    w.bit = 32;

    for (tidx, tb) in top_blocks.iter().enumerate() {
        let &TopBlock::Subblock { id, w: sw, raw, .. } = tb;
        if tidx == mod_idx? {
            let m_at = w.enter(2, MODULE_BLOCK, mw);
            let mut vst_patch_bit: Option<usize> = None;
            let mut cur_mod_abbrevs = 0usize;
            let mut vst_fn_entries: Vec<(u64, usize)> = Vec::new();
            let mut orig_fn_def_i = 0usize;
            let mut inserted_new_decls = false;
            let mut emitted_new_bodies = false;

            let align_module_word = |w: &mut W| {
                // Never emit raw zero padding bits inside MODULE_BLOCK (0 == END_BLOCK!).
                // An empty CONSTANTS_BLOCK aligns the bitstream cleanly to a 32-bit word boundary.
                if !w.bit.is_multiple_of(32) {
                    let c_at = w.enter(mw, CONSTANTS_BLOCK, 4);
                    w.end(4, c_at);
                }
            };

            let emit_new_mod_vals = |w: &mut W| {
                if emit_fc_section {
                    w.unabbrev(mw, MODULE_CODE_SECTIONNAME, &bytes_as_u64s(b"air.fc_initializer"));
                }
                // 1) Function-constant initializer globals (`addrspace(2)`, `externally_initialized`).
                for (_, &(soff, slen)) in new_gvs.iter().zip(new_gv_strtab.iter()) {
                    // Version 2 MODULE_CODE_GLOBALVAR:
                    // [strtab_off, strtab_sz, pointee_ty, (as<<2)|explicit(2)|const(1), initid,
                    //  linkage(LinkOnceODR=19), align(8->4), section, vis(Hidden=1), threadlocal(0),
                    //  unnamed_addr(0), externally_initialized(1), dllstorage(0), comdat(0), attrs(0), preemption(1)]
                    w.unabbrev(
                        mw,
                        MODULE_CODE_GLOBALVAR,
                        &[
                            soff as u64,
                            slen as u64,
                            t.i64,
                            (2u64 << 2) | 2 | 1,
                            undef_i64_vid + 1,
                            19,
                            4,
                            fc_section_idx,
                            1,
                            0,
                            0,
                            1,
                            0,
                            0,
                            0,
                            1,
                        ],
                    );
                }
                // 2) Helper declarations & definitions.
                for (nf, &(soff, slen)) in new_fns.iter().zip(new_fn_strtab.iter()) {
                    let (fnty, isproto, linkage, paramattr, unnamed_addr) = match nf {
                        NewModFn::DeclIsFcDefined { fnty, .. } => {
                            (*fnty, 1u64, 0u64, is_fc_def_paramattr_idx, 0u64)
                        }
                        NewModFn::DeclAtomicGlobal { fnty, .. } => (*fnty, 1u64, 0u64, 0u64, 0u64),
                        NewModFn::SlowReadInt { fnty, .. }
                        | NewModFn::SlowReadF32 { fnty, .. } => {
                            (*fnty, 0u64, 3u64, slow_read_paramattr_idx, 2u64)
                        }
                        NewModFn::SlowWriteInt { fnty, .. }
                        | NewModFn::SlowWriteF32 { fnty, .. } => {
                            (*fnty, 0u64, 3u64, slow_write_paramattr_idx, 2u64)
                        }
                        NewModFn::Wrapper { fnty, op, .. } => {
                            let pa = if op.is_readonly() {
                                wrap_read_paramattr_idx
                            } else {
                                wrap_mut_paramattr_idx
                            };
                            (*fnty, 0u64, 3u64, pa, 2u64)
                        }
                    };
                    // Version 2 MODULE_CODE_FUNCTION:
                    // [strtab_off, strtab_sz, fnty, cc, isproto, linkage, paramattr, align, section, visibility, gc, unnamed_addr]
                    w.unabbrev(
                        mw,
                        MODULE_CODE_FUNCTION,
                        &[
                            soff as u64,
                            slen as u64,
                            fnty,
                            0,
                            isproto,
                            linkage,
                            paramattr,
                            0,
                            0,
                            0,
                            0,
                            unnamed_addr,
                        ],
                    );
                }
                // 3) Module constants: `i64 undef` + `i32 fc_index` per injected function constant.
                let c_at = w.enter(mw, CONSTANTS_BLOCK, 4);
                w.unabbrev(4, CST_CODE_SETTYPE, &[t.i64]);
                w.unabbrev(4, CST_CODE_UNDEF, &[]);
                w.unabbrev(4, CST_CODE_SETTYPE, &[t.i32]);
                for gv in &new_gvs {
                    w.unabbrev(4, CST_CODE_INTEGER, &[encode_svbr(gv.fc_index as i64)]);
                }
                w.end(4, c_at);
            };

            let emit_new_bodies =
                |w: &mut W, new_fns: &[NewModFn], vst_fn_entries: &mut Vec<(u64, usize)>| {
                    for (i, nf) in new_fns.iter().enumerate() {
                        let vid = new_fn_base_vid + i as u64;
                        let enter_word = match nf {
                            NewModFn::DeclIsFcDefined { .. }
                            | NewModFn::DeclAtomicGlobal { .. } => continue,
                            NewModFn::SlowReadInt { ret_struct_ty, fc, .. } => {
                                emit_read_int_slow(w, mw, new_m, t, *ret_struct_ty, *fc)
                            }
                            NewModFn::SlowReadF32 { ret_struct_ty, fc, .. } => {
                                emit_read_f32_slow(w, mw, new_m, t, *ret_struct_ty, *fc)
                            }
                            NewModFn::SlowWriteInt { fc, .. } => {
                                emit_write_int_slow(w, mw, new_m, t, *fc)
                            }
                            NewModFn::SlowWriteF32 { fc, .. } => {
                                emit_write_f32_slow(w, mw, new_m, t, *fc)
                            }
                            NewModFn::Wrapper {
                                op,
                                tex_tid,
                                orig_retty,
                                orig_callee_vid,
                                orig_callee_fnty,
                                orig_param_count,
                                slow_vid_and_fnty,
                                atomic_global_vid_and_fnty,
                                fc,
                                ..
                            } => emit_wrapper_fn(
                                w,
                                mw,
                                new_m,
                                t,
                                *op,
                                *tex_tid,
                                *orig_retty,
                                *orig_callee_vid,
                                *orig_callee_fnty,
                                *orig_param_count,
                                *slow_vid_and_fnty,
                                *atomic_global_vid_and_fnty,
                                *fc,
                            ),
                        };
                        vst_fn_entries.push((vid, enter_word));
                    }
                };

            for (idx, it) in m_items.iter().enumerate() {
                if idx == insert_mod_vals_idx && !inserted_new_decls {
                    inserted_new_decls = true;
                    emit_new_mod_vals(&mut w);
                }
                match it {
                    BlockItem::Record(MODULE_CODE_VSTOFFSET, _) => {
                        // Emit a fixed-width 32-bit abbreviation `[Literal(13), Fixed(32)]` so
                        // we can backpatch the exact word offset of `VALUE_SYMTAB_BLOCK`!
                        let abbrev_id = (4 + cur_mod_abbrevs) as u64;
                        cur_mod_abbrevs += 1;
                        w.put(2, mw); // DEFINE_ABBREV
                        w.vbr(2, 5); // 2 ops
                        w.put(1, 1);
                        w.vbr(MODULE_CODE_VSTOFFSET, 8); // Literal(13)
                        w.put(0, 1);
                        w.put(1, 3); // Fixed
                        w.vbr(32, 5); // 32 bits
                        w.put(abbrev_id, mw);
                        vst_patch_bit = Some(w.bit);
                        w.put(0, 32);
                    }
                    BlockItem::Record(rc, rops) => {
                        w.unabbrev(mw, *rc, rops);
                    }
                    BlockItem::Subblock { id: sbid, w: sub_w, raw: sraw, .. } => {
                        if idx == type_block_idx {
                            let t_at = w.enter(mw, TYPE_BLOCK_NEW, *sub_w);
                            w.unabbrev(*sub_w, TYPE_CODE_NUMENTRY, &[tt.types.len() as u64]);
                            for (trc, trops) in &tt.raw_records {
                                w.unabbrev(*sub_w, *trc, trops);
                            }
                            w.end(*sub_w, t_at);
                            if pa_grp_block_idx.is_none() {
                                let g_at = w.enter(mw, PARAMATTR_GROUP_BLOCK, 3);
                                for (grc, grops) in &pa_grp_records {
                                    w.unabbrev(3, *grc, grops);
                                }
                                w.end(3, g_at);
                            }
                            if pa_block_idx.is_none() {
                                let p_at = w.enter(mw, PARAMATTR_BLOCK, 3);
                                for (prc, props) in &pa_records {
                                    w.unabbrev(3, *prc, props);
                                }
                                w.end(3, p_at);
                            }
                        } else if Some(idx) == pa_grp_block_idx {
                            let g_at = w.enter(mw, PARAMATTR_GROUP_BLOCK, *sub_w);
                            for (grc, grops) in &pa_grp_records {
                                w.unabbrev(*sub_w, *grc, grops);
                            }
                            w.end(*sub_w, g_at);
                        } else if Some(idx) == pa_block_idx {
                            let p_at = w.enter(mw, PARAMATTR_BLOCK, *sub_w);
                            for (prc, props) in &pa_records {
                                w.unabbrev(*sub_w, *prc, props);
                            }
                            w.end(*sub_w, p_at);
                        } else if idx == md_block_idx {
                            let md_str_abbrev_id =
                                4 + blockinfo.get(&METADATA_BLOCK).map_or(0, Vec::len) as u64;
                            let min_w = (64 - md_str_abbrev_id.leading_zeros()).max(4);
                            let md_w = (*sub_w).max(min_w);
                            let md_at = w.enter(mw, METADATA_BLOCK, md_w);
                            if md_has_strings_blob {
                                // DEFINE_ABBREV: [Literal(35), Vbr(6), Vbr(6), Blob]
                                w.put(2, md_w);
                                w.vbr(4, 5);
                                w.put(1, 1);
                                w.vbr(METADATA_STRINGS, 8);
                                w.put(0, 1);
                                w.put(2, 3); // Vbr
                                w.vbr(6, 5);
                                w.put(0, 1);
                                w.put(2, 3); // Vbr
                                w.vbr(6, 5);
                                w.put(0, 1);
                                w.put(5, 3); // Blob
                            }
                            for (mrc, mrops) in &kept_md_records {
                                if *mrc == METADATA_STRINGS && mrops.len() >= 2 {
                                    w.put(md_str_abbrev_id, md_w);
                                    w.vbr(mrops[0], 6);
                                    w.vbr(mrops[1], 6);
                                    let blob_len = mrops.len() - 2;
                                    w.vbr(blob_len as u64, 6);
                                    w.align();
                                    w.out.reserve(blob_len);
                                    for &byte in &mrops[2..] {
                                        w.out.push(byte as u8);
                                    }
                                    w.bit = w.out.len() * 8;
                                    w.align();
                                } else {
                                    w.unabbrev(md_w, *mrc, mrops);
                                }
                            }
                            w.end(md_w, md_at);
                        } else if *sbid == BLOCKINFO {
                            w.copy_subblock(mw, *sbid, *sub_w, sraw);
                            cur_mod_abbrevs += blockinfo.get(&MODULE_BLOCK).map_or(0, Vec::len);
                        } else if *sbid == FUNCTION_BLOCK {
                            let (fw, fitems) = rewritten_fns.remove(&idx)?;
                            align_module_word(&mut w);
                            let enter_word = w.out.len() / 4;
                            let orig_vid = *defined_fn_vids.get(orig_fn_def_i)?;
                            orig_fn_def_i += 1;
                            vst_fn_entries.push((orig_vid, enter_word));
                            let f_at = w.enter(mw, FUNCTION_BLOCK, fw);
                            for fi in fitems {
                                match fi {
                                    OutFnItem::Record(frc, fops) => w.unabbrev(fw, frc, &fops),
                                    OutFnItem::Constants(cw, crecs) => {
                                        let c_at = w.enter(fw, CONSTANTS_BLOCK, cw);
                                        for (crc, crops) in &crecs {
                                            w.unabbrev(cw, *crc, crops);
                                        }
                                        w.end(cw, c_at);
                                    }
                                    OutFnItem::FnSymtab(vw, vrecs) => {
                                        let v_at = w.enter(fw, VALUE_SYMTAB_BLOCK, vw);
                                        for (vrc, vrops) in &vrecs {
                                            w.unabbrev(vw, *vrc, vrops);
                                        }
                                        w.end(vw, v_at);
                                    }
                                    OutFnItem::FnMetadata { w: mw_fn, has_strings, recs } => {
                                        let md_str_abbrev_id = 4
                                            + blockinfo.get(&METADATA_BLOCK).map_or(0, Vec::len) as u64;
                                        let min_w = (64 - md_str_abbrev_id.leading_zeros()).max(4);
                                        let md_w = mw_fn.max(min_w);
                                        let m_sub = w.enter(fw, METADATA_BLOCK, md_w);
                                        if has_strings {
                                            w.put(2, md_w);
                                            w.vbr(4, 5);
                                            w.put(1, 1);
                                            w.vbr(METADATA_STRINGS, 8);
                                            w.put(0, 1);
                                            w.put(2, 3);
                                            w.vbr(6, 5);
                                            w.put(0, 1);
                                            w.put(2, 3);
                                            w.vbr(6, 5);
                                            w.put(0, 1);
                                            w.put(5, 3);
                                        }
                                        for (mrc, mrops) in &recs {
                                            if *mrc == METADATA_STRINGS && mrops.len() >= 2 {
                                                w.put(md_str_abbrev_id, md_w);
                                                w.vbr(mrops[0], 6);
                                                w.vbr(mrops[1], 6);
                                                let blob_len = mrops.len() - 2;
                                                w.vbr(blob_len as u64, 6);
                                                w.align();
                                                w.out.reserve(blob_len);
                                                for &byte in &mrops[2..] {
                                                    w.out.push(byte as u8);
                                                }
                                                w.bit = w.out.len() * 8;
                                                w.align();
                                            } else {
                                                w.unabbrev(md_w, *mrc, mrops);
                                            }
                                        }
                                        w.end(md_w, m_sub);
                                    }
                                    OutFnItem::FnMdAttachment(aw, arecs) => {
                                        let a_at = w.enter(fw, METADATA_ATTACHMENT_BLOCK, aw);
                                        for (arc, arops) in &arecs {
                                            w.unabbrev(aw, *arc, arops);
                                        }
                                        w.end(aw, a_at);
                                    }
                                    OutFnItem::RawSubblock { id: rid, w: rw, raw: rraw } => {
                                        w.copy_subblock(fw, rid, rw, rraw);
                                    }
                                }
                            }
                            w.end(fw, f_at);
                        } else if *sbid == VALUE_SYMTAB_BLOCK {
                            if !emitted_new_bodies {
                                emitted_new_bodies = true;
                                emit_new_bodies(&mut w, &new_fns, &mut vst_fn_entries);
                            }
                            align_module_word(&mut w);
                            let vst_word = (w.out.len() / 4) as u32;
                            if let Some(pbit) = vst_patch_bit {
                                patch_bits_u32(&mut w.out, pbit, vst_word);
                            }
                            let v_at = w.enter(mw, VALUE_SYMTAB_BLOCK, *sub_w);
                            for &(fvid, fword) in &vst_fn_entries {
                                w.unabbrev(*sub_w, VST_CODE_FNENTRY, &[fvid, fword as u64]);
                            }
                            w.end(*sub_w, v_at);
                        } else {
                            w.copy_subblock(mw, *sbid, *sub_w, sraw);
                        }
                    }
                }
            }

            if !emitted_new_bodies {
                emit_new_bodies(&mut w, &new_fns, &mut vst_fn_entries);
            }
            if !has_vst_block && vst_patch_bit.is_some() {
                align_module_word(&mut w);
                let vst_word = (w.out.len() / 4) as u32;
                if let Some(pbit) = vst_patch_bit {
                    patch_bits_u32(&mut w.out, pbit, vst_word);
                }
                let v_at = w.enter(mw, VALUE_SYMTAB_BLOCK, 4);
                for &(fvid, fword) in &vst_fn_entries {
                    w.unabbrev(4, VST_CODE_FNENTRY, &[fvid, fword as u64]);
                }
                w.end(4, v_at);
            }
            w.end(mw, m_at);
        } else if id == STRTAB_BLOCK {
            emit_strtab_block(&mut w, &strtab);
        } else if id == SYMTAB_BLOCK {
            // Copy SYMTAB verbatim (existing strtab offsets are unchanged; internal helpers are
            // not externally visible symbols).
            w.copy_subblock(2, id, sw, raw);
        } else {
            w.copy_subblock(2, id, sw, raw);
        }
    }

    Some(RewrittenAir {
        bytes: w.out,
        has_read_fc: need_read_fc,
        has_write_fc: need_write_fc,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        let hex = |h: [u8; 32]| -> String { h.iter().map(|b| format!("{b:02x}")).collect() };
        assert_eq!(
            hex(sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn sw_typed_format_covers_all_dxgi_typed_buffer_formats() {
        // Key formats including RGB32 and large mega-buffer formats
        assert_eq!(SwTypedFormat::from_dxgi(6), Some((SwTypedFormat::R32G32B32Float, 12)));
        assert_eq!(SwTypedFormat::from_dxgi(7), Some((SwTypedFormat::R32G32B32Uint, 12)));
        assert_eq!(SwTypedFormat::from_dxgi(8), Some((SwTypedFormat::R32G32B32Sint, 12)));
        assert_eq!(SwTypedFormat::from_dxgi(24), Some((SwTypedFormat::R10G10B10A2Unorm, 4)));
        assert_eq!(SwTypedFormat::from_dxgi(28), Some((SwTypedFormat::R8G8B8A8Unorm, 4)));
        assert_eq!(SwTypedFormat::from_dxgi(42), Some((SwTypedFormat::R32Uint, 4)));
        assert_eq!(SwTypedFormat::from_dxgi(57), Some((SwTypedFormat::R16Uint, 2)));
        // Block-compressed / typeless / depth must NOT match
        assert_eq!(SwTypedFormat::from_dxgi(1), None); // R32G32B32A32_TYPELESS
        assert_eq!(SwTypedFormat::from_dxgi(71), None); // BC1_UNORM
        assert_eq!(SwTypedFormat::from_dxgi(40), None); // D32_FLOAT
    }
}
