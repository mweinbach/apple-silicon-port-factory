// Ported from Wine 11.23 dlls/msasn1/ and include/msasn1.h (LGPL-2.1-or-later)

//! `msasn1.dll`: Microsoft ASN.1 Runtime (BER / DER / CER / PER).
//!
//! Provides module/encoder/decoder lifecycle (`ASN1_CreateModule`,
//! `ASN1_CloseModule`, `ASN1_CreateEncoder`, `ASN1_CloseEncoder`,
//! `ASN1_CreateDecoder`, `ASN1_CloseDecoder`, `ASN1_Encode`, `ASN1_Decode`,
//! `ASN1_FreeEncoded`, `ASN1_FreeDecoded`, options), full BER/DER/CER
//! primitive encoders and decoders (`ASN1BEREnc*`, `ASN1BERDec*`, `ASN1CEREnc*`),
//! bit-level PER helpers (`ASN1PER*`), and ASN.1 comparison/integer/memory
//! utilities (`ASN1bitstring_cmp`, `ASN1octetstring_cmp`,
//! `ASN1objectidentifier_cmp`, `ASN1intx_*`, etc.).

use std::ffi::c_void;

// Float-taking exports (`ASN1BEREncDouble`, `ASN1PEREncDouble`) go through
// `crate::win64_bridge!` + `EXTRA_EXPORTS` for exact Win64 XMM ABI on ARM64.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "ASN1BEREncDouble",
        ptr: crate::Ptr(crate::bridge_entry!(asn1_ber_enc_double_impl)),
    },
    crate::Export {
        name: "ASN1PEREncDouble",
        ptr: crate::Ptr(crate::bridge_entry!(asn1_per_enc_double_impl)),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Constants & Win64 C ABI Structures (msasn1.h, #pragma pack(8))
// ============================================================================

pub const ASN1_SUCCESS: i32 = 0;
pub const ASN1_ERR_INTERNAL: i32 = -1001;
pub const ASN1_ERR_EOD: i32 = -1002;
pub const ASN1_ERR_CORRUPT: i32 = -1003;
pub const ASN1_ERR_LARGE: i32 = -1004;
pub const ASN1_ERR_CONSTRAINT: i32 = -1005;
pub const ASN1_ERR_MEMORY: i32 = -1006;
pub const ASN1_ERR_OVERFLOW: i32 = -1007;
pub const ASN1_ERR_BADPDU: i32 = -1008;
pub const ASN1_ERR_BADARGS: i32 = -1009;
pub const ASN1_ERR_BADREAL: i32 = -1010;
pub const ASN1_ERR_BADTAG: i32 = -1011;
pub const ASN1_ERR_RULE: i32 = -1013;
pub const ASN1_ERR_UTF8: i32 = -1014;
pub const ASN1_ERR_NYI: i32 = -1052;

const ASN1_PER_RULE: u32 = 0x0003;
const ASN1_BER_RULE: u32 = 0x0700;

const ASN1ENCODE_APPEND: u32 = 0x0000_0001;
const ASN1ENCODE_SETBUFFER: u32 = 0x0000_0008;
const ASN1ENCODE_ALLOCATEBUFFER: u32 = 0x0000_0010;

const ASN1DECODE_REWINDBUFFER: u32 = 0x0000_0004;
const ASN1DECODE_SETBUFFER: u32 = 0x0000_0008;

const ASN1_ENC_MAGIC: u32 = 0x4443_4E45; // "ENCD"
const ASN1_DEC_MAGIC: u32 = 0x4443_4544; // "DECD"

const ASN1OPT_CHANGE_RULE: u32 = 0x101;
const ASN1OPT_GET_RULE: u32 = 0x201;
const ASN1OPT_NOT_REUSE_BUFFER: u32 = 0x301;
const ASN1OPT_REWIND_BUFFER: u32 = 0x302;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1Module {
    pub n_module_name: u32,
    pub e_rule: u32,
    pub dw_flags: u32,
    pub c_pdus: u32,
    pub apfn_free_memory: *const usize,
    pub acb_struct_size: *const u32,
    pub apfn_encoder: *const usize,
    pub apfn_decoder: *const usize,
}
const _: () = assert!(std::mem::size_of::<Asn1Module>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1Encoding {
    pub magic: u32,
    pub version: u32,
    pub module: *mut Asn1Module,
    pub buf: *mut u8,
    pub size: u32,
    pub len: u32,
    pub err: i32,
    pub bit: u32,
    pub pos: *mut u8,
    pub cb_extra_header: u32,
    pub e_rule: u32,
    pub dw_flags: u32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<Asn1Encoding>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1Decoding {
    pub magic: u32,
    pub version: u32,
    pub module: *mut Asn1Module,
    pub buf: *mut u8,
    pub size: u32,
    pub len: u32,
    pub err: i32,
    pub bit: u32,
    pub pos: *mut u8,
    pub e_rule: u32,
    pub dw_flags: u32,
}
const _: () = assert!(std::mem::size_of::<Asn1Decoding>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1LenVal {
    pub length: u32,
    pub _pad: u32,
    pub value: *mut u8,
}
const _: () = assert!(std::mem::size_of::<Asn1LenVal>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1EncodedOid {
    pub length: u16,
    pub _pad: [u16; 3],
    pub value: *mut u8,
}
const _: () = assert!(std::mem::size_of::<Asn1EncodedOid>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1OidNode {
    pub next: *mut Asn1OidNode,
    pub value: u32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<Asn1OidNode>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1Oid2 {
    pub count: u16,
    pub _pad: u16,
    pub value: [u32; 16],
}
const _: () = assert!(std::mem::size_of::<Asn1Oid2>() == 68);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1UtcTime {
    pub year: u8,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub universal: u8,
    pub _pad: u8,
    pub diff: i16,
}
const _: () = assert!(std::mem::size_of::<Asn1UtcTime>() == 10);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1GeneralizedTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub _pad0: u8,
    pub millisecond: u16,
    pub universal: u8,
    pub _pad1: u8,
    pub diff: i16,
}
const _: () = assert!(std::mem::size_of::<Asn1GeneralizedTime>() == 14);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Asn1OptionParam {
    pub e_option: u32,
    pub _pad: u32,
    pub val_ptr_or_u32: usize,
    pub extra_u32: u32,
    pub _pad2: u32,
}

// ============================================================================
// Internal Buffer Helpers
// ============================================================================

unsafe fn enc_ensure(enc: *mut Asn1Encoding, need: usize) -> bool {
    if enc.is_null() {
        return false;
    }
    let mut e = std::ptr::read_unaligned(enc);
    let used = if e.buf.is_null() || e.pos.is_null() {
        0usize
    } else {
        (e.pos as usize).saturating_sub(e.buf as usize)
    };
    let req = match used.checked_add(need) {
        Some(v) => v,
        None => {
            e.err = ASN1_ERR_OVERFLOW;
            std::ptr::write_unaligned(enc, e);
            return false;
        }
    };
    if !e.buf.is_null() && (e.size as usize) >= req {
        return true;
    }
    if (e.dw_flags & ASN1ENCODE_SETBUFFER) != 0 && !e.buf.is_null() {
        e.err = ASN1_ERR_OVERFLOW;
        std::ptr::write_unaligned(enc, e);
        return false;
    }
    let new_cap = req.next_power_of_two().max(256);
    let new_buf = if e.buf.is_null() {
        crate::heap::alloc(new_cap, true) as *mut u8
    } else {
        crate::heap::realloc(e.buf as *mut c_void, new_cap, true, false) as *mut u8
    };
    if new_buf.is_null() {
        e.err = ASN1_ERR_MEMORY;
        std::ptr::write_unaligned(enc, e);
        return false;
    }
    e.buf = new_buf;
    e.pos = new_buf.add(used);
    e.size = new_cap as u32;
    e.dw_flags |= ASN1ENCODE_ALLOCATEBUFFER;
    std::ptr::write_unaligned(enc, e);
    true
}

unsafe fn enc_put_bytes(enc: *mut Asn1Encoding, data: &[u8]) -> i32 {
    if !enc_ensure(enc, data.len()) {
        return 0;
    }
    let mut e = std::ptr::read_unaligned(enc);
    if !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), e.pos, data.len());
        e.pos = e.pos.add(data.len());
        e.len = (e.pos as usize).saturating_sub(e.buf as usize) as u32;
        std::ptr::write_unaligned(enc, e);
    }
    1
}

unsafe fn enc_put_byte(enc: *mut Asn1Encoding, b: u8) -> i32 {
    enc_put_bytes(enc, &[b])
}

unsafe fn dec_remaining(dec: *mut Asn1Decoding) -> usize {
    if dec.is_null() {
        return 0;
    }
    let d = std::ptr::read_unaligned(dec);
    if d.buf.is_null() || d.pos.is_null() {
        return 0;
    }
    let off = (d.pos as usize).saturating_sub(d.buf as usize);
    (d.size as usize).saturating_sub(off)
}

unsafe fn dec_take(dec: *mut Asn1Decoding, n: usize) -> Option<Vec<u8>> {
    if dec_remaining(dec) < n {
        if !dec.is_null() {
            let mut d = std::ptr::read_unaligned(dec);
            d.err = ASN1_ERR_EOD;
            std::ptr::write_unaligned(dec, d);
        }
        return None;
    }
    let mut d = std::ptr::read_unaligned(dec);
    let mut out = vec![0u8; n];
    if n > 0 {
        std::ptr::copy_nonoverlapping(d.pos, out.as_mut_ptr(), n);
        d.pos = d.pos.add(n);
        d.len = (d.pos as usize).saturating_sub(d.buf as usize) as u32;
        std::ptr::write_unaligned(dec, d);
    }
    Some(out)
}

unsafe fn dec_take_byte(dec: *mut Asn1Decoding) -> Option<u8> {
    dec_take(dec, 1).map(|v| v[0])
}

/// Encode an ASN.1 BER tag (Windows packs class+constructed into high bits or standard tag byte).
fn encode_ber_tag(tag: u32) -> Vec<u8> {
    // Windows msasn1 passes tag as either:
    //  - standard single byte <= 0xFF (with class/constructed bits in bits 5..7)
    //  - or MSASN1 packed tag: class in bits 30..31, constructed in bit 29, tagnum in bits 0..28
    if tag <= 0xFF && (tag & 0x1F) != 0x1F {
        return vec![tag as u8];
    }
    let class_bits = ((tag >> 24) & 0xE0) as u8;
    let num = tag & 0x1FFF_FFFF;
    if num < 31 {
        return vec![class_bits | (num as u8)];
    }
    let mut out = vec![class_bits | 0x1F];
    let mut parts = Vec::new();
    let mut v = num;
    parts.push((v & 0x7F) as u8);
    v >>= 7;
    while v > 0 {
        parts.push(((v & 0x7F) as u8) | 0x80);
        v >>= 7;
    }
    parts.reverse();
    out.extend_from_slice(&parts);
    out
}

fn encode_ber_length(len: u32) -> Vec<u8> {
    if len < 0x80 {
        vec![len as u8]
    } else if len <= 0xFF {
        vec![0x81, len as u8]
    } else if len <= 0xFFFF {
        let b = (len as u16).to_be_bytes();
        vec![0x82, b[0], b[1]]
    } else if len <= 0xFF_FFFF {
        let b = len.to_be_bytes();
        vec![0x83, b[1], b[2], b[3]]
    } else {
        let b = len.to_be_bytes();
        vec![0x84, b[0], b[1], b[2], b[3]]
    }
}

unsafe fn decode_ber_tag_inner(dec: *mut Asn1Decoding, peek: bool) -> Option<u32> {
    if dec.is_null() {
        return None;
    }
    let saved = std::ptr::read_unaligned(dec);
    let b0 = dec_take_byte(dec)?;
    let num_low = b0 & 0x1F;
    let tag = if num_low < 0x1F {
        b0 as u32
    } else {
        let class_bits = ((b0 & 0xE0) as u32) << 24;
        let mut num = 0u32;
        for _ in 0..5 {
            let b = dec_take_byte(dec)?;
            num = (num << 7) | ((b & 0x7F) as u32);
            if (b & 0x80) == 0 {
                break;
            }
        }
        class_bits | num
    };
    if peek {
        std::ptr::write_unaligned(dec, saved);
    }
    Some(tag)
}

/// Returns `Some((len, is_indefinite))`.
unsafe fn decode_ber_length_inner(dec: *mut Asn1Decoding) -> Option<(u32, bool)> {
    let b0 = dec_take_byte(dec)?;
    if (b0 & 0x80) == 0 {
        return Some((b0 as u32, false));
    }
    let n = (b0 & 0x7F) as usize;
    if n == 0 {
        return Some((0, true));
    }
    if n > 4 {
        let mut d = std::ptr::read_unaligned(dec);
        d.err = ASN1_ERR_LARGE;
        std::ptr::write_unaligned(dec, d);
        return None;
    }
    let bytes = dec_take(dec, n)?;
    let mut v = 0u32;
    for b in bytes {
        v = (v << 8) | (b as u32);
    }
    Some((v, false))
}

unsafe fn dec_expect_tag_and_len(dec: *mut Asn1Decoding, expected_tag: u32) -> Option<u32> {
    let tag = decode_ber_tag_inner(dec, false)?;
    if expected_tag != 0 && tag != expected_tag && (tag & 0xDF) != (expected_tag & 0xDF) {
        let mut d = std::ptr::read_unaligned(dec);
        d.err = ASN1_ERR_BADTAG;
        std::ptr::write_unaligned(dec, d);
        return None;
    }
    let (len, _indef) = decode_ber_length_inner(dec)?;
    Some(len)
}

// Wine 12.0-rc2 dlls/msasn1/msasn1.spec exposes the BER OID entry
// points as stubs. Apply X.690 section 8.19 here: the first combined
// subidentifier can reach 80 + u32::MAX even with 32-bit output arcs.
fn encode_oid_arcs(arcs: &[u32]) -> Option<Vec<u8>> {
    if arcs.len() < 2 || arcs[0] > 2 || (arcs[0] < 2 && arcs[1] >= 40) {
        return None;
    }
    let mut out = Vec::new();
    let first = u64::from(arcs[0]) * 40 + u64::from(arcs[1]);
    push_base128(&mut out, first);
    for &arc in &arcs[2..] {
        push_base128(&mut out, u64::from(arc));
    }
    Some(out)
}

fn push_base128(out: &mut Vec<u8>, mut val: u64) {
    let mut tmp = [0u8; 5];
    let mut n = 0usize;
    tmp[n] = (val & 0x7F) as u8;
    n += 1;
    val >>= 7;
    while val > 0 {
        tmp[n] = ((val & 0x7F) as u8) | 0x80;
        n += 1;
        val >>= 7;
    }
    for i in (0..n).rev() {
        out.push(tmp[i]);
    }
}

fn decode_oid_arcs(bytes: &[u8]) -> Option<Vec<u32>> {
    if bytes.is_empty() {
        return None;
    }
    let mut arcs = Vec::new();
    let mut i = 0usize;
    let mut first = true;
    while i < bytes.len() {
        if bytes[i] == 0x80 {
            return None; // redundant leading base-128 zero group
        }
        let mut val = 0u64;
        let mut steps = 0usize;
        loop {
            if i >= bytes.len() || steps >= 5 {
                return None;
            }
            let b = bytes[i];
            i += 1;
            steps += 1;
            val = (val << 7) | u64::from(b & 0x7F);
            if (b & 0x80) == 0 {
                break;
            }
        }
        if first {
            first = false;
            if val < 40 {
                arcs.push(0);
                arcs.push(u32::try_from(val).ok()?);
            } else if val < 80 {
                arcs.push(1);
                arcs.push((val - 40) as u32);
            } else {
                arcs.push(2);
                arcs.push(u32::try_from(val - 80).ok()?);
            }
        } else {
            arcs.push(u32::try_from(val).ok()?);
        }
    }
    Some(arcs)
}

fn encode_signed_int_bytes(v: i32) -> Vec<u8> {
    let b = v.to_be_bytes();
    let mut start = 0usize;
    while start < 3 {
        if (b[start] == 0x00 && (b[start + 1] & 0x80) == 0)
            || (b[start] == 0xFF && (b[start + 1] & 0x80) != 0)
        {
            start += 1;
        } else {
            break;
        }
    }
    b[start..].to_vec()
}

fn encode_unsigned_int_bytes(v: u32) -> Vec<u8> {
    let b = v.to_be_bytes();
    let mut start = 0usize;
    while start < 3 && b[start] == 0 {
        start += 1;
    }
    let mut out = Vec::with_capacity(5);
    if (b[start] & 0x80) != 0 {
        out.push(0);
    }
    out.extend_from_slice(&b[start..]);
    out
}

fn decode_signed_i64(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() || bytes.len() > 8 {
        return None;
    }
    let mut v: i64 = if (bytes[0] & 0x80) != 0 { -1 } else { 0 };
    for &b in bytes {
        v = (v << 8) | (b as i64);
    }
    Some(v)
}

fn decode_unsigned_u64(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut s = bytes;
    if s.len() > 1 && s[0] == 0 {
        s = &s[1..];
    }
    if s.len() > 8 {
        return None;
    }
    let mut v = 0u64;
    for &b in s {
        v = (v << 8) | (b as u64);
    }
    Some(v)
}

fn encode_real_double(val: f64) -> Vec<u8> {
    if val == 0.0 && !val.is_sign_negative() {
        return Vec::new();
    }
    if val.is_infinite() {
        return vec![if val.is_sign_positive() { 0x40 } else { 0x41 }];
    }
    if val.is_nan() {
        return vec![0x42];
    }
    let bits = val.to_bits();
    let neg = (bits >> 63) != 0;
    let raw_exp = ((bits >> 52) & 0x7FF) as i32;
    let mut mant = bits & 0x000F_FFFF_FFFF_FFFF;
    let mut exp = if raw_exp == 0 {
        -1022 - 52
    } else {
        mant |= 1u64 << 52;
        raw_exp - 1023 - 52
    };
    while mant != 0 && (mant & 1) == 0 {
        mant >>= 1;
        exp += 1;
    }
    let exp_bytes = encode_signed_int_bytes(exp);
    let mut header = 0x80u8;
    if neg {
        header |= 0x40;
    }
    let mut out = Vec::new();
    match exp_bytes.len() {
        1 => out.push(header),
        2 => out.push(header | 0x01),
        3 => out.push(header | 0x02),
        _ => {
            out.push(header | 0x03);
            out.push(exp_bytes.len() as u8);
        }
    }
    out.extend_from_slice(&exp_bytes);
    let mb = mant.to_be_bytes();
    let mut ms = 0;
    while ms < 7 && mb[ms] == 0 {
        ms += 1;
    }
    out.extend_from_slice(&mb[ms..]);
    out
}

fn decode_real_double(bytes: &[u8]) -> Option<f64> {
    if bytes.is_empty() {
        return Some(0.0);
    }
    let hdr = bytes[0];
    if (hdr & 0xC0) == 0x40 {
        return match hdr {
            0x40 => Some(f64::INFINITY),
            0x41 => Some(f64::NEG_INFINITY),
            0x42 => Some(f64::NAN),
            0x43 => Some(-0.0),
            _ => None,
        };
    }
    if (hdr & 0x80) != 0 {
        let neg = (hdr & 0x40) != 0;
        let base_shift: i32 = match (hdr >> 4) & 0x03 {
            0 => 1,
            1 => 3,
            2 => 4,
            _ => return None,
        };
        let scale = ((hdr >> 2) & 0x03) as u32;
        let (exp_len, exp_off) = match hdr & 0x03 {
            0 => (1usize, 1usize),
            1 => (2usize, 1usize),
            2 => (3usize, 1usize),
            _ => {
                if bytes.len() < 2 {
                    return None;
                }
                (bytes[1] as usize, 2usize)
            }
        };
        if exp_off + exp_len > bytes.len() {
            return None;
        }
        let exp = decode_signed_i64(&bytes[exp_off..exp_off + exp_len])?
            .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let mant = decode_unsigned_u64(&bytes[exp_off + exp_len..])? as f64;
        let mut v = mant * (1u64 << scale) as f64 * (2.0f64).powi(exp.saturating_mul(base_shift));
        if neg {
            v = -v;
        }
        return Some(v);
    }
    None
}

// ============================================================================
// Float-taking Exports (via win64_bridge! + EXTRA_EXPORTS)
// ============================================================================

unsafe extern "win64" fn asn1_ber_enc_double_impl(
    enc: *mut Asn1Encoding,
    tag: u32,
    val: f64,
) -> i32 {
    if enc.is_null() {
        return 0;
    }
    let body = encode_real_double(val);
    let t = encode_ber_tag(if tag == 0 { 0x09 } else { tag });
    let l = encode_ber_length(body.len() as u32);
    if enc_put_bytes(enc, &t) == 0 || enc_put_bytes(enc, &l) == 0 {
        return 0;
    }
    enc_put_bytes(enc, &body)
}
crate::win64_bridge!(fn asn1_ber_enc_double_impl(*mut Asn1Encoding, u32, f64) -> i32);

unsafe extern "win64" fn asn1_per_enc_double_impl(enc: *mut Asn1Encoding, val: f64) -> i32 {
    if enc.is_null() {
        return 0;
    }
    let body = encode_real_double(val);
    let l = encode_ber_length(body.len() as u32);
    if enc_put_bytes(enc, &l) == 0 {
        return 0;
    }
    enc_put_bytes(enc, &body)
}
crate::win64_bridge!(fn asn1_per_enc_double_impl(*mut Asn1Encoding, f64) -> i32);

// ============================================================================
// Core Module, Encoder & Decoder Lifecycle Exports
// ============================================================================

pub unsafe extern "win64" fn ASN1_CreateModule(
    _ver: u32,
    rule: u32,
    flags: u32,
    pdu: u32,
    encoder: *const usize,
    decoder: *const usize,
    freemem: *const usize,
    size: *const u32,
    magic: u32,
) -> *mut Asn1Module {
    if encoder.is_null() || decoder.is_null() || freemem.is_null() || size.is_null() {
        return std::ptr::null_mut();
    }
    let ptr = crate::heap::alloc(std::mem::size_of::<Asn1Module>(), true) as *mut Asn1Module;
    if ptr.is_null() {
        return std::ptr::null_mut();
    }
    let has_rule = (rule & (ASN1_PER_RULE | ASN1_BER_RULE)) != 0;
    std::ptr::write_unaligned(
        ptr,
        Asn1Module {
            n_module_name: magic,
            e_rule: rule,
            dw_flags: flags,
            c_pdus: pdu,
            apfn_free_memory: freemem,
            acb_struct_size: size,
            apfn_encoder: if has_rule { encoder } else { std::ptr::null() },
            apfn_decoder: if has_rule { decoder } else { std::ptr::null() },
        },
    );
    ptr
}

pub unsafe extern "win64" fn ASN1_CloseModule(module: *mut Asn1Module) {
    if !module.is_null() && crate::heap::is_ours(module as *mut c_void) {
        crate::heap::free(module as *mut c_void);
    }
}

pub unsafe extern "win64" fn ASN1_CreateEncoder(
    module: *mut Asn1Module,
    encoder: *mut *mut Asn1Encoding,
    buf: *mut u8,
    bufsize: u32,
    _parent: *mut Asn1Encoding,
) -> i32 {
    if module.is_null() || encoder.is_null() {
        return ASN1_ERR_BADARGS;
    }
    let m = std::ptr::read_unaligned(module);
    let ptr = crate::heap::alloc(std::mem::size_of::<Asn1Encoding>(), true) as *mut Asn1Encoding;
    if ptr.is_null() {
        return ASN1_ERR_MEMORY;
    }
    let mut e = Asn1Encoding {
        magic: ASN1_ENC_MAGIC,
        version: 0,
        module,
        buf: std::ptr::null_mut(),
        size: 0,
        len: 0,
        err: ASN1_SUCCESS,
        bit: 0,
        pos: std::ptr::null_mut(),
        cb_extra_header: 0,
        e_rule: m.e_rule,
        dw_flags: m.dw_flags,
        _pad: 0,
    };
    if !buf.is_null() && bufsize > 0 {
        e.buf = buf;
        e.pos = buf;
        e.size = bufsize;
        e.dw_flags |= ASN1ENCODE_SETBUFFER;
    }
    std::ptr::write_unaligned(ptr, e);
    std::ptr::write_unaligned(encoder, ptr);
    ASN1_SUCCESS
}

pub unsafe extern "win64" fn ASN1_CloseEncoder(encoder: *mut Asn1Encoding) {
    if !encoder.is_null() && crate::heap::is_ours(encoder as *mut c_void) {
        crate::heap::free(encoder as *mut c_void);
    }
}

pub unsafe extern "win64" fn ASN1_CloseEncoder2(encoder: *mut Asn1Encoding) {
    if !encoder.is_null() {
        let e = std::ptr::read_unaligned(encoder);
        if (e.dw_flags & ASN1ENCODE_ALLOCATEBUFFER) != 0
            && !e.buf.is_null()
            && crate::heap::is_ours(e.buf as *mut c_void)
        {
            crate::heap::free(e.buf as *mut c_void);
        }
        ASN1_CloseEncoder(encoder);
    }
}

pub unsafe extern "win64" fn ASN1_CreateDecoder(
    module: *mut Asn1Module,
    decoder: *mut *mut Asn1Decoding,
    buf: *mut u8,
    bufsize: u32,
    _parent: *mut Asn1Decoding,
) -> i32 {
    if module.is_null() || decoder.is_null() {
        return ASN1_ERR_BADARGS;
    }
    let m = std::ptr::read_unaligned(module);
    let ptr = crate::heap::alloc(std::mem::size_of::<Asn1Decoding>(), true) as *mut Asn1Decoding;
    if ptr.is_null() {
        return ASN1_ERR_MEMORY;
    }
    let mut d = Asn1Decoding {
        magic: ASN1_DEC_MAGIC,
        version: 0,
        module,
        buf: std::ptr::null_mut(),
        size: bufsize,
        len: 0,
        err: ASN1_SUCCESS,
        bit: 0,
        pos: std::ptr::null_mut(),
        e_rule: m.e_rule,
        dw_flags: m.dw_flags,
    };
    if !buf.is_null() {
        d.buf = buf;
        d.pos = buf;
        d.dw_flags |= ASN1DECODE_SETBUFFER;
    }
    std::ptr::write_unaligned(ptr, d);
    std::ptr::write_unaligned(decoder, ptr);
    ASN1_SUCCESS
}

pub unsafe extern "win64" fn ASN1_CreateDecoderEx(
    module: *mut Asn1Module,
    decoder: *mut *mut Asn1Decoding,
    buf: *mut u8,
    bufsize: u32,
    parent: *mut Asn1Decoding,
    _flags: u32,
) -> i32 {
    ASN1_CreateDecoder(module, decoder, buf, bufsize, parent)
}

pub unsafe extern "win64" fn ASN1_CloseDecoder(decoder: *mut Asn1Decoding) {
    if !decoder.is_null() && crate::heap::is_ours(decoder as *mut c_void) {
        crate::heap::free(decoder as *mut c_void);
    }
}

pub unsafe extern "win64" fn ASN1_Encode(
    encoder: *mut Asn1Encoding,
    in_data: *mut c_void,
    pdu_num: u32,
    flags: u32,
    buf: *mut u8,
    bufsize: u32,
) -> i32 {
    if encoder.is_null() || in_data.is_null() {
        return ASN1_ERR_BADARGS;
    }
    let mut e = std::ptr::read_unaligned(encoder);
    if e.module.is_null() {
        e.err = ASN1_ERR_BADARGS;
        std::ptr::write_unaligned(encoder, e);
        return ASN1_ERR_BADARGS;
    }
    let m = std::ptr::read_unaligned(e.module);
    if pdu_num >= m.c_pdus || m.apfn_encoder.is_null() {
        e.err = ASN1_ERR_BADPDU;
        std::ptr::write_unaligned(encoder, e);
        return ASN1_ERR_BADPDU;
    }
    if (flags & ASN1ENCODE_SETBUFFER) != 0 && !buf.is_null() {
        e.buf = buf;
        e.pos = buf;
        e.size = bufsize;
        e.len = 0;
        e.dw_flags = (e.dw_flags & !ASN1ENCODE_ALLOCATEBUFFER) | ASN1ENCODE_SETBUFFER;
    } else if (flags & ASN1ENCODE_APPEND) == 0 {
        if !e.buf.is_null() {
            e.pos = e.buf;
            e.len = 0;
        }
    }
    e.err = ASN1_SUCCESS;
    std::ptr::write_unaligned(encoder, e);

    let pfn = std::ptr::read_unaligned(m.apfn_encoder.add(pdu_num as usize));
    if pfn == 0 {
        ASN1EncSetError(encoder, ASN1_ERR_BADPDU);
        return ASN1_ERR_BADPDU;
    }
    // Invoke guest-provided PDU encoder callback via call_guest8.
    let rc = if (e.e_rule & ASN1_BER_RULE) != 0 {
        crate::call_guest8(pfn, encoder as u64, 0, in_data as u64, 0, 0, 0, 0, 0) as i32
    } else {
        crate::call_guest8(pfn, encoder as u64, in_data as u64, 0, 0, 0, 0, 0, 0) as i32
    };
    let cur = std::ptr::read_unaligned(encoder);
    if rc == 0 && cur.err == ASN1_SUCCESS {
        ASN1EncSetError(encoder, ASN1_ERR_INTERNAL);
        return ASN1_ERR_INTERNAL;
    }
    cur.err
}

pub unsafe extern "win64" fn ASN1_Decode(
    decoder: *mut Asn1Decoding,
    out_data: *mut *mut c_void,
    pdu_num: u32,
    flags: u32,
    buf: *mut u8,
    bufsize: u32,
) -> i32 {
    if decoder.is_null() {
        return ASN1_ERR_BADARGS;
    }
    let mut d = std::ptr::read_unaligned(decoder);
    if (flags & ASN1DECODE_SETBUFFER) != 0 || !buf.is_null() {
        if buf.is_null() || bufsize == 0 {
            d.err = ASN1_ERR_BADARGS;
            std::ptr::write_unaligned(decoder, d);
            return ASN1_ERR_BADARGS;
        }
        d.buf = buf;
        d.pos = buf;
        d.size = bufsize;
        d.len = 0;
    } else if (flags & ASN1DECODE_REWINDBUFFER) != 0 && !d.buf.is_null() {
        d.pos = d.buf;
        d.len = 0;
    }
    if d.buf.is_null() || d.size == 0 || d.module.is_null() {
        d.err = ASN1_ERR_BADARGS;
        std::ptr::write_unaligned(decoder, d);
        return ASN1_ERR_BADARGS;
    }
    let m = std::ptr::read_unaligned(d.module);
    if pdu_num >= m.c_pdus || m.apfn_decoder.is_null() || out_data.is_null() {
        d.err = ASN1_ERR_BADPDU;
        std::ptr::write_unaligned(decoder, d);
        return ASN1_ERR_BADPDU;
    }
    let pfn = std::ptr::read_unaligned(m.apfn_decoder.add(pdu_num as usize));
    if pfn == 0 {
        d.err = ASN1_ERR_BADPDU;
        std::ptr::write_unaligned(decoder, d);
        return ASN1_ERR_BADPDU;
    }
    let struct_sz = if !m.acb_struct_size.is_null() {
        std::ptr::read_unaligned(m.acb_struct_size.add(pdu_num as usize)) as usize
    } else {
        0
    };
    let dst = if struct_sz > 0 {
        crate::heap::alloc(struct_sz, true)
    } else {
        std::ptr::null_mut()
    };
    d.err = ASN1_SUCCESS;
    std::ptr::write_unaligned(decoder, d);
    let rc = if (d.e_rule & ASN1_BER_RULE) != 0 {
        crate::call_guest8(pfn, decoder as u64, 0, dst as u64, 0, 0, 0, 0, 0) as i32
    } else {
        crate::call_guest8(pfn, decoder as u64, dst as u64, 0, 0, 0, 0, 0, 0) as i32
    };
    let cur = std::ptr::read_unaligned(decoder);
    if rc == 0 || cur.err < 0 {
        if !dst.is_null() {
            crate::heap::free(dst);
        }
        std::ptr::write_unaligned(out_data, std::ptr::null_mut());
        return if cur.err < 0 { cur.err } else { ASN1_ERR_CORRUPT };
    }
    std::ptr::write_unaligned(out_data, dst);
    ASN1_SUCCESS
}

pub unsafe extern "win64" fn ASN1_FreeEncoded(_encoder: *mut Asn1Encoding, buf: *mut c_void) {
    ASN1Free(buf);
}

pub unsafe extern "win64" fn ASN1_FreeDecoded(
    decoder: *mut Asn1Decoding,
    buf: *mut c_void,
    pdu_num: u32,
) {
    if buf.is_null() {
        return;
    }
    if !decoder.is_null() && pdu_num != u32::MAX {
        let d = std::ptr::read_unaligned(decoder);
        if !d.module.is_null() {
            let m = std::ptr::read_unaligned(d.module);
            if pdu_num < m.c_pdus && !m.apfn_free_memory.is_null() {
                let pfn = std::ptr::read_unaligned(m.apfn_free_memory.add(pdu_num as usize));
                if pfn != 0 {
                    crate::call_guest8(pfn, buf as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
    ASN1Free(buf);
}

pub unsafe extern "win64" fn ASN1_GetEncoderOption(
    encoder: *mut Asn1Encoding,
    param: *mut Asn1OptionParam,
) -> i32 {
    if encoder.is_null() || param.is_null() {
        return ASN1_ERR_BADARGS;
    }
    let e = std::ptr::read_unaligned(encoder);
    let mut p = std::ptr::read_unaligned(param);
    match p.e_option {
        ASN1OPT_GET_RULE => {
            p.val_ptr_or_u32 = e.e_rule as usize;
            std::ptr::write_unaligned(param, p);
            ASN1_SUCCESS
        }
        _ => ASN1_ERR_BADARGS,
    }
}

pub unsafe extern "win64" fn ASN1_SetEncoderOption(
    encoder: *mut Asn1Encoding,
    param: *const Asn1OptionParam,
) -> i32 {
    if encoder.is_null() || param.is_null() {
        return ASN1_ERR_BADARGS;
    }
    let mut e = std::ptr::read_unaligned(encoder);
    let p = std::ptr::read_unaligned(param);
    match p.e_option {
        ASN1OPT_CHANGE_RULE => {
            e.e_rule = p.val_ptr_or_u32 as u32;
            std::ptr::write_unaligned(encoder, e);
            ASN1_SUCCESS
        }
        ASN1OPT_NOT_REUSE_BUFFER => {
            e.buf = std::ptr::null_mut();
            e.pos = std::ptr::null_mut();
            e.size = 0;
            e.len = 0;
            std::ptr::write_unaligned(encoder, e);
            ASN1_SUCCESS
        }
        ASN1OPT_REWIND_BUFFER => {
            e.pos = e.buf;
            e.len = 0;
            e.bit = 0;
            std::ptr::write_unaligned(encoder, e);
            ASN1_SUCCESS
        }
        _ => ASN1_ERR_BADARGS,
    }
}

pub unsafe extern "win64" fn ASN1_GetDecoderOption(
    decoder: *mut Asn1Decoding,
    param: *mut Asn1OptionParam,
) -> i32 {
    if decoder.is_null() || param.is_null() {
        return ASN1_ERR_BADARGS;
    }
    let d = std::ptr::read_unaligned(decoder);
    let mut p = std::ptr::read_unaligned(param);
    match p.e_option {
        ASN1OPT_GET_RULE => {
            p.val_ptr_or_u32 = d.e_rule as usize;
            std::ptr::write_unaligned(param, p);
            ASN1_SUCCESS
        }
        _ => ASN1_ERR_BADARGS,
    }
}

pub unsafe extern "win64" fn ASN1_SetDecoderOption(
    decoder: *mut Asn1Decoding,
    param: *const Asn1OptionParam,
) -> i32 {
    if decoder.is_null() || param.is_null() {
        return ASN1_ERR_BADARGS;
    }
    let mut d = std::ptr::read_unaligned(decoder);
    let p = std::ptr::read_unaligned(param);
    match p.e_option {
        ASN1OPT_CHANGE_RULE => {
            d.e_rule = p.val_ptr_or_u32 as u32;
            std::ptr::write_unaligned(decoder, d);
            ASN1_SUCCESS
        }
        ASN1OPT_REWIND_BUFFER => {
            d.pos = d.buf;
            d.len = 0;
            d.bit = 0;
            std::ptr::write_unaligned(decoder, d);
            ASN1_SUCCESS
        }
        _ => ASN1_ERR_BADARGS,
    }
}

// ============================================================================
// Memory & Error State Helpers
// ============================================================================

pub unsafe extern "win64" fn ASN1DecAlloc(_dec: *mut Asn1Decoding, size: u32) -> *mut c_void {
    crate::heap::alloc((size as usize).max(1), true)
}

pub unsafe extern "win64" fn ASN1DecRealloc(
    _dec: *mut Asn1Decoding,
    ptr: *mut c_void,
    size: u32,
) -> *mut c_void {
    if ptr.is_null() {
        crate::heap::alloc((size as usize).max(1), true)
    } else {
        crate::heap::realloc(ptr, (size as usize).max(1), true, false)
    }
}

pub unsafe extern "win64" fn ASN1Free(ptr: *mut c_void) {
    if !ptr.is_null() && crate::heap::is_ours(ptr) {
        crate::heap::free(ptr);
    }
}

pub unsafe extern "win64" fn ASN1DecSetError(dec: *mut Asn1Decoding, err: i32) -> i32 {
    if !dec.is_null() {
        let mut d = std::ptr::read_unaligned(dec);
        d.err = err;
        std::ptr::write_unaligned(dec, d);
    }
    err
}

pub unsafe extern "win64" fn ASN1EncSetError(enc: *mut Asn1Encoding, err: i32) -> i32 {
    if !enc.is_null() {
        let mut e = std::ptr::read_unaligned(enc);
        e.err = err;
        std::ptr::write_unaligned(enc, e);
    }
    err
}

pub unsafe extern "win64" fn ASN1DecAbort(dec: *mut Asn1Decoding) {
    if !dec.is_null() {
        let mut d = std::ptr::read_unaligned(dec);
        d.pos = d.buf;
        d.len = 0;
        std::ptr::write_unaligned(dec, d);
    }
}

pub unsafe extern "win64" fn ASN1DecDone(_dec: *mut Asn1Decoding) {}

pub unsafe extern "win64" fn ASN1EncAbort(enc: *mut Asn1Encoding) {
    if !enc.is_null() {
        let mut e = std::ptr::read_unaligned(enc);
        e.pos = e.buf;
        e.len = 0;
        std::ptr::write_unaligned(enc, e);
    }
}

pub unsafe extern "win64" fn ASN1EncDone(_enc: *mut Asn1Encoding) {}

// ============================================================================
// BER / DER Encoders
// ============================================================================

pub unsafe extern "win64" fn ASN1BEREncCheck(enc: *mut Asn1Encoding, need: u32) -> i32 {
    if enc_ensure(enc, need as usize) { 1 } else { 0 }
}

pub unsafe extern "win64" fn ASN1BEREncFlush(enc: *mut Asn1Encoding) -> i32 {
    if enc.is_null() { 0 } else { 1 }
}

pub unsafe extern "win64" fn ASN1BEREncTag(enc: *mut Asn1Encoding, tag: u32) -> i32 {
    let bytes = encode_ber_tag(tag);
    enc_put_bytes(enc, &bytes)
}

pub unsafe extern "win64" fn ASN1BEREncLength(enc: *mut Asn1Encoding, len: u32) -> i32 {
    let bytes = encode_ber_length(len);
    enc_put_bytes(enc, &bytes)
}

pub unsafe extern "win64" fn ASN1BEREncExplicitTag(
    enc: *mut Asn1Encoding,
    tag: u32,
    p_len_offset: *mut u32,
) -> i32 {
    if ASN1BEREncTag(enc, tag) == 0 {
        return 0;
    }
    if !p_len_offset.is_null() {
        let e = std::ptr::read_unaligned(enc);
        let off = (e.pos as usize).saturating_sub(e.buf as usize) as u32;
        std::ptr::write_unaligned(p_len_offset, off);
    }
    // Emit indefinite-length marker 0x80 (closed by ASN1BEREncEndOfContents).
    enc_put_byte(enc, 0x80)
}

pub unsafe extern "win64" fn ASN1BEREncEndOfContents(
    enc: *mut Asn1Encoding,
    len_offset: u32,
) -> i32 {
    if enc.is_null() {
        return 0;
    }
    let e = std::ptr::read_unaligned(enc);
    if !e.buf.is_null() && (len_offset as usize) < (e.len as usize) {
        let content_len = (e.len as usize) - (len_offset as usize) - 1;
        if content_len < 0x80 {
            std::ptr::write_unaligned(e.buf.add(len_offset as usize), content_len as u8);
            return 1;
        }
    }
    enc_put_bytes(enc, &[0x00, 0x00])
}

pub unsafe extern "win64" fn ASN1BEREncBool(enc: *mut Asn1Encoding, tag: u32, val: u8) -> i32 {
    let t = encode_ber_tag(if tag == 0 { 0x01 } else { tag });
    if enc_put_bytes(enc, &t) == 0 {
        return 0;
    }
    enc_put_bytes(enc, &[0x01, if val != 0 { 0xFF } else { 0x00 }])
}

pub unsafe extern "win64" fn ASN1BEREncNull(enc: *mut Asn1Encoding, tag: u32) -> i32 {
    let t = encode_ber_tag(if tag == 0 { 0x05 } else { tag });
    if enc_put_bytes(enc, &t) == 0 {
        return 0;
    }
    enc_put_byte(enc, 0x00)
}

pub unsafe extern "win64" fn ASN1BEREncS32(enc: *mut Asn1Encoding, tag: u32, val: i32) -> i32 {
    let t = encode_ber_tag(if tag == 0 { 0x02 } else { tag });
    let body = encode_signed_int_bytes(val);
    let l = encode_ber_length(body.len() as u32);
    if enc_put_bytes(enc, &t) == 0 || enc_put_bytes(enc, &l) == 0 {
        return 0;
    }
    enc_put_bytes(enc, &body)
}

pub unsafe extern "win64" fn ASN1BEREncU32(enc: *mut Asn1Encoding, tag: u32, val: u32) -> i32 {
    let t = encode_ber_tag(if tag == 0 { 0x02 } else { tag });
    let body = encode_unsigned_int_bytes(val);
    let l = encode_ber_length(body.len() as u32);
    if enc_put_bytes(enc, &t) == 0 || enc_put_bytes(enc, &l) == 0 {
        return 0;
    }
    enc_put_bytes(enc, &body)
}

pub unsafe extern "win64" fn ASN1BEREncSX(
    enc: *mut Asn1Encoding,
    tag: u32,
    val: *const Asn1LenVal,
) -> i32 {
    if val.is_null() {
        return 0;
    }
    let v = std::ptr::read_unaligned(val);
    let bytes = if v.length == 0 || v.value.is_null() {
        &[0u8][..]
    } else {
        std::slice::from_raw_parts(v.value, v.length as usize)
    };
    let t = encode_ber_tag(if tag == 0 { 0x02 } else { tag });
    let l = encode_ber_length(bytes.len() as u32);
    if enc_put_bytes(enc, &t) == 0 || enc_put_bytes(enc, &l) == 0 {
        return 0;
    }
    enc_put_bytes(enc, bytes)
}

pub unsafe extern "win64" fn ASN1BEREncOctetString(
    enc: *mut Asn1Encoding,
    tag: u32,
    len: u32,
    val: *const u8,
) -> i32 {
    if len > 0 && val.is_null() {
        return 0;
    }
    let t = encode_ber_tag(if tag == 0 { 0x04 } else { tag });
    let l = encode_ber_length(len);
    if enc_put_bytes(enc, &t) == 0 || enc_put_bytes(enc, &l) == 0 {
        return 0;
    }
    if len == 0 {
        1
    } else {
        enc_put_bytes(enc, std::slice::from_raw_parts(val, len as usize))
    }
}

pub unsafe extern "win64" fn ASN1BEREncBitString(
    enc: *mut Asn1Encoding,
    tag: u32,
    bit_len: u32,
    val: *const u8,
) -> i32 {
    let nbytes = ((bit_len as usize) + 7) / 8;
    if nbytes > 0 && val.is_null() {
        return 0;
    }
    let unused = ((8 - (bit_len % 8)) % 8) as u8;
    let t = encode_ber_tag(if tag == 0 { 0x03 } else { tag });
    let l = encode_ber_length((nbytes + 1) as u32);
    if enc_put_bytes(enc, &t) == 0 || enc_put_bytes(enc, &l) == 0 || enc_put_byte(enc, unused) == 0 {
        return 0;
    }
    if nbytes == 0 {
        1
    } else {
        enc_put_bytes(enc, std::slice::from_raw_parts(val, nbytes))
    }
}

pub unsafe extern "win64" fn ASN1BEREncRemoveZeroBits(
    p_bit_len: *mut u32,
    val: *const u8,
) -> i32 {
    if p_bit_len.is_null() {
        return 0;
    }
    let mut blen = std::ptr::read_unaligned(p_bit_len);
    if blen == 0 || val.is_null() {
        return 1;
    }
    while blen > 0 {
        let bit_idx = (blen - 1) as usize;
        let b = std::ptr::read_unaligned(val.add(bit_idx / 8));
        if ((b >> (7 - (bit_idx % 8))) & 1) != 0 {
            break;
        }
        blen -= 1;
    }
    std::ptr::write_unaligned(p_bit_len, blen);
    1
}

pub unsafe extern "win64" fn ASN1BEREncCharString(
    enc: *mut Asn1Encoding,
    tag: u32,
    len: u32,
    val: *const u8,
) -> i32 {
    ASN1BEREncOctetString(enc, if tag == 0 { 0x16 } else { tag }, len, val)
}

pub unsafe extern "win64" fn ASN1BEREncChar16String(
    enc: *mut Asn1Encoding,
    tag: u32,
    len: u32,
    val: *const u16,
) -> i32 {
    if len > 0 && val.is_null() {
        return 0;
    }
    let mut be = Vec::with_capacity((len as usize) * 2);
    for i in 0..(len as usize) {
        be.extend_from_slice(&std::ptr::read_unaligned(val.add(i)).to_be_bytes());
    }
    ASN1BEREncOctetString(enc, if tag == 0 { 0x1E } else { tag }, be.len() as u32, be.as_ptr())
}

pub unsafe extern "win64" fn ASN1BEREncChar32String(
    enc: *mut Asn1Encoding,
    tag: u32,
    len: u32,
    val: *const u32,
) -> i32 {
    if len > 0 && val.is_null() {
        return 0;
    }
    let mut be = Vec::with_capacity((len as usize) * 4);
    for i in 0..(len as usize) {
        be.extend_from_slice(&std::ptr::read_unaligned(val.add(i)).to_be_bytes());
    }
    ASN1BEREncOctetString(enc, if tag == 0 { 0x1C } else { tag }, be.len() as u32, be.as_ptr())
}

pub unsafe extern "win64" fn ASN1BEREncMultibyteString(
    enc: *mut Asn1Encoding,
    tag: u32,
    val: *const Asn1LenVal,
) -> i32 {
    if val.is_null() {
        return 0;
    }
    let v = std::ptr::read_unaligned(val);
    ASN1BEREncCharString(enc, tag, v.length, v.value)
}

pub unsafe extern "win64" fn ASN1BEREncZeroMultibyteString(
    enc: *mut Asn1Encoding,
    tag: u32,
    val: *const u8,
) -> i32 {
    let len = if val.is_null() { 0 } else { crate::strings::strlen(val) as u32 };
    ASN1BEREncCharString(enc, tag, len, val)
}

pub unsafe extern "win64" fn ASN1BEREncUTF8String(
    enc: *mut Asn1Encoding,
    tag: u32,
    len: u32,
    val: *const u16,
) -> i32 {
    if len > 0 && val.is_null() {
        return 0;
    }
    let mut u16s = Vec::with_capacity(len as usize);
    for i in 0..(len as usize) {
        u16s.push(std::ptr::read_unaligned(val.add(i)));
    }
    let utf8 = String::from_utf16_lossy(&u16s);
    ASN1BEREncOctetString(
        enc,
        if tag == 0 { 0x0C } else { tag },
        utf8.len() as u32,
        utf8.as_ptr(),
    )
}

pub unsafe extern "win64" fn ASN1BEREncObjectIdentifier(
    enc: *mut Asn1Encoding,
    tag: u32,
    val: *const *mut Asn1OidNode,
) -> i32 {
    if val.is_null() {
        return 0;
    }
    let mut arcs = Vec::new();
    let mut cur = std::ptr::read_unaligned(val);
    while !cur.is_null() {
        let node = std::ptr::read_unaligned(cur);
        arcs.push(node.value);
        cur = node.next;
    }
    let Some(body) = encode_oid_arcs(&arcs) else {
        ASN1EncSetError(enc, ASN1_ERR_CORRUPT);
        return 0;
    };
    ASN1BEREncOctetString(enc, if tag == 0 { 0x06 } else { tag }, body.len() as u32, body.as_ptr())
}

pub unsafe extern "win64" fn ASN1BEREncObjectIdentifier2(
    enc: *mut Asn1Encoding,
    tag: u32,
    val: *const Asn1Oid2,
) -> i32 {
    if val.is_null() {
        return 0;
    }
    let oid = std::ptr::read_unaligned(val);
    let n = oid.count as usize;
    if n > oid.value.len() {
        ASN1EncSetError(enc, ASN1_ERR_LARGE);
        return 0;
    }
    let Some(body) = encode_oid_arcs(&oid.value[..n]) else {
        ASN1EncSetError(enc, ASN1_ERR_CORRUPT);
        return 0;
    };
    ASN1BEREncOctetString(enc, if tag == 0 { 0x06 } else { tag }, body.len() as u32, body.as_ptr())
}

pub unsafe extern "win64" fn ASN1BEREncEoid(
    enc: *mut Asn1Encoding,
    tag: u32,
    val: *const Asn1EncodedOid,
) -> i32 {
    if val.is_null() {
        return 0;
    }
    let eoid = std::ptr::read_unaligned(val);
    ASN1BEREncOctetString(enc, if tag == 0 { 0x06 } else { tag }, eoid.length as u32, eoid.value)
}

pub unsafe extern "win64" fn ASN1BERDotVal2Eoid(
    enc: *mut Asn1Encoding,
    dot_val: *const u8,
    eoid: *mut Asn1EncodedOid,
) -> i32 {
    if dot_val.is_null() || eoid.is_null() {
        return 0;
    }
    let s = crate::strings::from_ansi(dot_val);
    let mut arcs = Vec::new();
    for part in s.split('.') {
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            ASN1EncSetError(enc, ASN1_ERR_CORRUPT);
            return 0;
        }
        let Ok(v) = part.parse::<u32>() else {
            ASN1EncSetError(enc, ASN1_ERR_CORRUPT);
            return 0;
        };
        arcs.push(v);
    }
    let Some(body) = encode_oid_arcs(&arcs) else {
        ASN1EncSetError(enc, ASN1_ERR_CORRUPT);
        return 0;
    };
    if body.len() > u16::MAX as usize {
        ASN1EncSetError(enc, ASN1_ERR_LARGE);
        return 0;
    }
    let buf = crate::heap::alloc(body.len(), false) as *mut u8;
    if buf.is_null() {
        ASN1EncSetError(enc, ASN1_ERR_MEMORY);
        return 0;
    }
    std::ptr::copy_nonoverlapping(body.as_ptr(), buf, body.len());
    std::ptr::write_unaligned(
        eoid,
        Asn1EncodedOid { length: body.len() as u16, _pad: [0; 3], value: buf },
    );
    1
}

pub unsafe extern "win64" fn ASN1BEREoid2DotVal(
    dec: *mut Asn1Decoding,
    eoid: *const Asn1EncodedOid,
    out_str: *mut *mut u8,
) -> i32 {
    if eoid.is_null() || out_str.is_null() {
        return 0;
    }
    let eo = std::ptr::read_unaligned(eoid);
    if eo.length == 0 || eo.value.is_null() {
        return 0;
    }
    let slice = std::slice::from_raw_parts(eo.value, eo.length as usize);
    let Some(arcs) = decode_oid_arcs(slice) else {
        ASN1DecSetError(dec, ASN1_ERR_CORRUPT);
        return 0;
    };
    let s = arcs.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(".");
    let p = crate::heap::alloc(s.len() + 1, true) as *mut u8;
    if p.is_null() {
        return 0;
    }
    std::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
    std::ptr::write_unaligned(out_str, p);
    1
}

pub unsafe extern "win64" fn ASN1BEREoid_free(eoid: *mut Asn1EncodedOid) {
    if eoid.is_null() {
        return;
    }
    let mut eo = std::ptr::read_unaligned(eoid);
    if !eo.value.is_null() {
        ASN1Free(eo.value as *mut c_void);
        eo.value = std::ptr::null_mut();
        eo.length = 0;
        std::ptr::write_unaligned(eoid, eo);
    }
}

pub unsafe extern "win64" fn ASN1BEREncUTCTime(
    enc: *mut Asn1Encoding,
    tag: u32,
    val: *const Asn1UtcTime,
) -> i32 {
    if val.is_null() {
        return 0;
    }
    let t = std::ptr::read_unaligned(val);
    let s = format!(
        "{:02}{:02}{:02}{:02}{:02}{:02}Z",
        t.year % 100,
        t.month,
        t.day,
        t.hour,
        t.minute,
        t.second
    );
    ASN1BEREncOctetString(enc, if tag == 0 { 0x17 } else { tag }, s.len() as u32, s.as_ptr())
}

pub unsafe extern "win64" fn ASN1BEREncGeneralizedTime(
    enc: *mut Asn1Encoding,
    tag: u32,
    val: *const Asn1GeneralizedTime,
) -> i32 {
    if val.is_null() {
        return 0;
    }
    let t = std::ptr::read_unaligned(val);
    let s = format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}Z",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    );
    ASN1BEREncOctetString(enc, if tag == 0 { 0x18 } else { tag }, s.len() as u32, s.as_ptr())
}

pub unsafe extern "win64" fn ASN1BEREncOpenType(
    enc: *mut Asn1Encoding,
    val: *const Asn1LenVal,
) -> i32 {
    if val.is_null() {
        return 0;
    }
    let v = std::ptr::read_unaligned(val);
    if v.length == 0 {
        return 1;
    }
    if v.value.is_null() {
        return 0;
    }
    enc_put_bytes(enc, std::slice::from_raw_parts(v.value, v.length as usize))
}

// ============================================================================
// BER / DER Decoders
// ============================================================================

pub unsafe extern "win64" fn ASN1BERDecCheck(dec: *mut Asn1Decoding, need: u32) -> i32 {
    if dec_remaining(dec) >= (need as usize) { 1 } else { 0 }
}

pub unsafe extern "win64" fn ASN1BERDecFlush(_dec: *mut Asn1Decoding) -> i32 {
    1
}

pub unsafe extern "win64" fn ASN1BERDecTag(
    dec: *mut Asn1Decoding,
    tag: u32,
    p_constructed: *mut u32,
) -> i32 {
    let Some(found) = decode_ber_tag_inner(dec, false) else {
        return 0;
    };
    if tag != 0 && found != tag && (found & 0xDF) != (tag & 0xDF) {
        ASN1DecSetError(dec, ASN1_ERR_BADTAG);
        return 0;
    }
    if !p_constructed.is_null() {
        let is_c = if (found <= 0xFF && (found & 0x20) != 0) || (found > 0xFF && (found & 0x2000_0000) != 0) {
            1
        } else {
            0
        };
        std::ptr::write_unaligned(p_constructed, is_c);
    }
    1
}

pub unsafe extern "win64" fn ASN1BERDecPeekTag(dec: *mut Asn1Decoding, p_tag: *mut u32) -> i32 {
    if p_tag.is_null() {
        return 0;
    }
    let Some(t) = decode_ber_tag_inner(dec, true) else {
        return 0;
    };
    std::ptr::write_unaligned(p_tag, t);
    1
}

pub unsafe extern "win64" fn ASN1BERDecLength(
    dec: *mut Asn1Decoding,
    p_len: *mut u32,
    p_infinite: *mut u32,
) -> i32 {
    let Some((len, indef)) = decode_ber_length_inner(dec) else {
        return 0;
    };
    if !p_len.is_null() {
        std::ptr::write_unaligned(p_len, len);
    }
    if !p_infinite.is_null() {
        std::ptr::write_unaligned(p_infinite, if indef { 1 } else { 0 });
    }
    1
}

pub unsafe extern "win64" fn ASN1BERDecExplicitTag(
    dec: *mut Asn1Decoding,
    tag: u32,
    dd_out: *mut *mut Asn1Decoding,
    p_di: *mut *mut u8,
) -> i32 {
    let Some(found) = decode_ber_tag_inner(dec, false) else {
        return 0;
    };
    if tag != 0 && found != tag && (found & 0xDF) != (tag & 0xDF) {
        ASN1DecSetError(dec, ASN1_ERR_BADTAG);
        return 0;
    }
    let Some((len, indef)) = decode_ber_length_inner(dec) else {
        return 0;
    };
    if !indef && dec_remaining(dec) < len as usize {
        ASN1DecSetError(dec, ASN1_ERR_EOD);
        return 0;
    }
    let d = std::ptr::read_unaligned(dec);
    if !dd_out.is_null() {
        std::ptr::write_unaligned(dd_out, dec);
    }
    if !p_di.is_null() {
        let di = if indef { std::ptr::null_mut() } else { d.pos.add(len as usize) };
        std::ptr::write_unaligned(p_di, di);
    }
    1
}

pub unsafe extern "win64" fn ASN1BERDecEndOfContents(
    dec: *mut Asn1Decoding,
    _dd: *mut Asn1Decoding,
    di: *mut u8,
) -> i32 {
    if dec.is_null() {
        return 0;
    }
    if di.is_null() {
        let Some(b) = dec_take(dec, 2) else { return 0; };
        return if b == [0, 0] { 1 } else { 0 };
    }
    let mut d = std::ptr::read_unaligned(dec);
    if (d.pos as usize) < (di as usize) {
        d.pos = di;
        d.len = (d.pos as usize).saturating_sub(d.buf as usize) as u32;
        std::ptr::write_unaligned(dec, d);
    }
    1
}

pub unsafe extern "win64" fn ASN1BERDecNotEndOfContents(
    dec: *mut Asn1Decoding,
    di: *mut u8,
) -> i32 {
    if dec.is_null() {
        return 0;
    }
    let d = std::ptr::read_unaligned(dec);
    if !di.is_null() {
        return if (d.pos as usize) < (di as usize) { 1 } else { 0 };
    }
    if dec_remaining(dec) < 2 {
        return 0;
    }
    let b0 = std::ptr::read_unaligned(d.pos);
    let b1 = std::ptr::read_unaligned(d.pos.add(1));
    if b0 == 0 && b1 == 0 { 0 } else { 1 }
}

pub unsafe extern "win64" fn ASN1BERDecSkip(dec: *mut Asn1Decoding) -> i32 {
    if decode_ber_tag_inner(dec, false).is_none() {
        return 0;
    }
    let Some((len, indef)) = decode_ber_length_inner(dec) else {
        return 0;
    };
    if indef {
        while ASN1BERDecNotEndOfContents(dec, std::ptr::null_mut()) != 0 {
            if ASN1BERDecSkip(dec) == 0 {
                return 0;
            }
        }
        return ASN1BERDecEndOfContents(dec, dec, std::ptr::null_mut());
    }
    if dec_take(dec, len as usize).is_some() { 1 } else { 0 }
}

pub unsafe extern "win64" fn ASN1BERDecBool(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut u8,
) -> i32 {
    if out.is_null() {
        return 0;
    }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x01 } else { tag }) else {
        return 0;
    };
    if len != 1 {
        ASN1DecSetError(dec, ASN1_ERR_CORRUPT);
        return 0;
    }
    let Some(b) = dec_take_byte(dec) else { return 0; };
    std::ptr::write_unaligned(out, if b != 0 { 1 } else { 0 });
    1
}

pub unsafe extern "win64" fn ASN1BERDecNull(dec: *mut Asn1Decoding, tag: u32) -> i32 {
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x05 } else { tag }) else {
        return 0;
    };
    if len != 0 {
        ASN1DecSetError(dec, ASN1_ERR_CORRUPT);
        return 0;
    }
    1
}

pub unsafe extern "win64" fn ASN1BERDecS8Val(dec: *mut Asn1Decoding, tag: u32, out: *mut i8) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x02 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(v) = decode_signed_i64(&bytes) else { return 0; };
    if v < i8::MIN as i64 || v > i8::MAX as i64 { return 0; }
    std::ptr::write_unaligned(out, v as i8);
    1
}

pub unsafe extern "win64" fn ASN1BERDecS16Val(dec: *mut Asn1Decoding, tag: u32, out: *mut i16) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x02 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(v) = decode_signed_i64(&bytes) else { return 0; };
    if v < i16::MIN as i64 || v > i16::MAX as i64 { return 0; }
    std::ptr::write_unaligned(out, v as i16);
    1
}

pub unsafe extern "win64" fn ASN1BERDecS32Val(dec: *mut Asn1Decoding, tag: u32, out: *mut i32) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x02 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(v) = decode_signed_i64(&bytes) else { return 0; };
    if v < i32::MIN as i64 || v > i32::MAX as i64 { return 0; }
    std::ptr::write_unaligned(out, v as i32);
    1
}

pub unsafe extern "win64" fn ASN1BERDecU8Val(dec: *mut Asn1Decoding, tag: u32, out: *mut u8) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x02 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(v) = decode_unsigned_u64(&bytes) else { return 0; };
    if v > u8::MAX as u64 { return 0; }
    std::ptr::write_unaligned(out, v as u8);
    1
}

pub unsafe extern "win64" fn ASN1BERDecU16Val(dec: *mut Asn1Decoding, tag: u32, out: *mut u16) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x02 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(v) = decode_unsigned_u64(&bytes) else { return 0; };
    if v > u16::MAX as u64 { return 0; }
    std::ptr::write_unaligned(out, v as u16);
    1
}

pub unsafe extern "win64" fn ASN1BERDecU32Val(dec: *mut Asn1Decoding, tag: u32, out: *mut u32) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x02 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(v) = decode_unsigned_u64(&bytes) else { return 0; };
    if v > u32::MAX as u64 { return 0; }
    std::ptr::write_unaligned(out, v as u32);
    1
}

pub unsafe extern "win64" fn ASN1BERDecSXVal(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x02 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let p = crate::heap::alloc(bytes.len().max(1), false) as *mut u8;
    if p.is_null() { return 0; }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    std::ptr::write_unaligned(out, Asn1LenVal { length: bytes.len() as u32, _pad: 0, value: p });
    1
}

pub unsafe extern "win64" fn ASN1BERDecDouble(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut f64,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x09 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(v) = decode_real_double(&bytes) else {
        ASN1DecSetError(dec, ASN1_ERR_BADREAL);
        return 0;
    };
    std::ptr::write_unaligned(out, v);
    1
}

pub unsafe extern "win64" fn ASN1BERDecOctetString(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x04 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let p = if bytes.is_empty() {
        std::ptr::null_mut()
    } else {
        let alloc = crate::heap::alloc(bytes.len(), false) as *mut u8;
        if alloc.is_null() { return 0; }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), alloc, bytes.len());
        alloc
    };
    std::ptr::write_unaligned(out, Asn1LenVal { length: len, _pad: 0, value: p });
    1
}

pub unsafe extern "win64" fn ASN1BERDecOctetString2(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x04 } else { tag }) else { return 0; };
    if dec_remaining(dec) < len as usize {
        ASN1DecSetError(dec, ASN1_ERR_EOD);
        return 0;
    }
    let mut d = std::ptr::read_unaligned(dec);
    let ptr = d.pos;
    d.pos = d.pos.add(len as usize);
    d.len = (d.pos as usize).saturating_sub(d.buf as usize) as u32;
    std::ptr::write_unaligned(dec, d);
    std::ptr::write_unaligned(out, Asn1LenVal { length: len, _pad: 0, value: ptr });
    1
}

pub unsafe extern "win64" fn ASN1BERDecBitString(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x03 } else { tag }) else { return 0; };
    if len == 0 {
        ASN1DecSetError(dec, ASN1_ERR_CORRUPT);
        return 0;
    }
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let unused = bytes[0];
    if unused > 7 || (len == 1 && unused != 0) {
        ASN1DecSetError(dec, ASN1_ERR_CORRUPT);
        return 0;
    }
    let body = &bytes[1..];
    let Some(bit_len) = (body.len() as u32)
        .checked_mul(8)
        .and_then(|bits| bits.checked_sub(unused as u32))
    else {
        ASN1DecSetError(dec, ASN1_ERR_LARGE);
        return 0;
    };
    let p = if body.is_empty() {
        std::ptr::null_mut()
    } else {
        let alloc = crate::heap::alloc(body.len(), false) as *mut u8;
        if alloc.is_null() { return 0; }
        std::ptr::copy_nonoverlapping(body.as_ptr(), alloc, body.len());
        alloc
    };
    std::ptr::write_unaligned(out, Asn1LenVal { length: bit_len, _pad: 0, value: p });
    1
}

pub unsafe extern "win64" fn ASN1BERDecBitString2(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x03 } else { tag }) else { return 0; };
    if len == 0 || dec_remaining(dec) < len as usize {
        ASN1DecSetError(dec, ASN1_ERR_CORRUPT);
        return 0;
    }
    let mut d = std::ptr::read_unaligned(dec);
    let unused = std::ptr::read_unaligned(d.pos);
    if unused > 7 || (len == 1 && unused != 0) {
        ASN1DecSetError(dec, ASN1_ERR_CORRUPT);
        return 0;
    }
    let body_ptr = d.pos.add(1);
    let body_len = len - 1;
    let Some(bit_len) = body_len
        .checked_mul(8)
        .and_then(|bits| bits.checked_sub(unused as u32))
    else {
        ASN1DecSetError(dec, ASN1_ERR_LARGE);
        return 0;
    };
    d.pos = d.pos.add(len as usize);
    d.len = (d.pos as usize).saturating_sub(d.buf as usize) as u32;
    std::ptr::write_unaligned(dec, d);
    std::ptr::write_unaligned(out, Asn1LenVal { length: bit_len, _pad: 0, value: body_ptr });
    1
}

pub unsafe extern "win64" fn ASN1BERDecCharString(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    ASN1BERDecOctetString(dec, if tag == 0 { 0x16 } else { tag }, out)
}

pub unsafe extern "win64" fn ASN1BERDecChar16String(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x1E } else { tag }) else { return 0; };
    if len % 2 != 0 { return 0; }
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let count = bytes.len() / 2;
    let p = crate::heap::alloc((count * 2).max(2), true) as *mut u16;
    if p.is_null() { return 0; }
    for i in 0..count {
        let ch = u16::from_be_bytes([bytes[i * 2], bytes[i * 2 + 1]]);
        std::ptr::write_unaligned(p.add(i), ch);
    }
    std::ptr::write_unaligned(out, Asn1LenVal { length: count as u32, _pad: 0, value: p as *mut u8 });
    1
}

pub unsafe extern "win64" fn ASN1BERDecChar32String(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x1C } else { tag }) else { return 0; };
    if len % 4 != 0 { return 0; }
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let count = bytes.len() / 4;
    let p = crate::heap::alloc((count * 4).max(4), true) as *mut u32;
    if p.is_null() { return 0; }
    for i in 0..count {
        let ch = u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        std::ptr::write_unaligned(p.add(i), ch);
    }
    std::ptr::write_unaligned(out, Asn1LenVal { length: count as u32, _pad: 0, value: p as *mut u8 });
    1
}

pub unsafe extern "win64" fn ASN1BERDecZeroCharString(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut *mut u8,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x16 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let p = crate::heap::alloc(bytes.len() + 1, true) as *mut u8;
    if p.is_null() { return 0; }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    }
    std::ptr::write_unaligned(out, p);
    1
}

pub unsafe extern "win64" fn ASN1BERDecZeroChar16String(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut *mut u16,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x1E } else { tag }) else { return 0; };
    if len % 2 != 0 { return 0; }
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let count = bytes.len() / 2;
    let p = crate::heap::alloc((count + 1) * 2, true) as *mut u16;
    if p.is_null() { return 0; }
    for i in 0..count {
        std::ptr::write_unaligned(p.add(i), u16::from_be_bytes([bytes[i * 2], bytes[i * 2 + 1]]));
    }
    std::ptr::write_unaligned(out, p);
    1
}

pub unsafe extern "win64" fn ASN1BERDecZeroChar32String(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut *mut u32,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x1C } else { tag }) else { return 0; };
    if len % 4 != 0 { return 0; }
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let count = bytes.len() / 4;
    let p = crate::heap::alloc((count + 1) * 4, true) as *mut u32;
    if p.is_null() { return 0; }
    for i in 0..count {
        std::ptr::write_unaligned(p.add(i), u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()));
    }
    std::ptr::write_unaligned(out, p);
    1
}

pub unsafe extern "win64" fn ASN1BERDecMultibyteString(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    ASN1BERDecCharString(dec, tag, out)
}

pub unsafe extern "win64" fn ASN1BERDecZeroMultibyteString(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut *mut u8,
) -> i32 {
    ASN1BERDecZeroCharString(dec, tag, out)
}

pub unsafe extern "win64" fn ASN1BERDecUTF8String(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1LenVal,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x0C } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Ok(s) = std::str::from_utf8(&bytes) else {
        ASN1DecSetError(dec, ASN1_ERR_UTF8);
        return 0;
    };
    let wide: Vec<u16> = s.encode_utf16().collect();
    let p = crate::heap::alloc((wide.len() * 2).max(2), true) as *mut u16;
    if p.is_null() { return 0; }
    if !wide.is_empty() {
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, p as *mut u8, wide.len() * 2);
    }
    std::ptr::write_unaligned(out, Asn1LenVal { length: wide.len() as u32, _pad: 0, value: p as *mut u8 });
    1
}

pub unsafe extern "win64" fn ASN1BERDecObjectIdentifier(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut *mut Asn1OidNode,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x06 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(arcs) = decode_oid_arcs(&bytes) else {
        ASN1DecSetError(dec, ASN1_ERR_CORRUPT);
        return 0;
    };
    let mut head: *mut Asn1OidNode = std::ptr::null_mut();
    for &arc in arcs.iter().rev() {
        let node = crate::heap::alloc(std::mem::size_of::<Asn1OidNode>(), true) as *mut Asn1OidNode;
        if node.is_null() {
            ASN1objectidentifier_free(&mut head);
            return 0;
        }
        std::ptr::write_unaligned(node, Asn1OidNode { next: head, value: arc, _pad: 0 });
        head = node;
    }
    std::ptr::write_unaligned(out, head);
    1
}

pub unsafe extern "win64" fn ASN1BERDecObjectIdentifier2(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1Oid2,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x06 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(arcs) = decode_oid_arcs(&bytes) else {
        ASN1DecSetError(dec, ASN1_ERR_CORRUPT);
        return 0;
    };
    if arcs.len() > 16 {
        ASN1DecSetError(dec, ASN1_ERR_LARGE);
        return 0;
    }
    let mut oid = Asn1Oid2 { count: arcs.len() as u16, _pad: 0, value: [0; 16] };
    for (i, &a) in arcs.iter().enumerate() {
        oid.value[i] = a;
    }
    std::ptr::write_unaligned(out, oid);
    1
}

pub unsafe extern "win64" fn ASN1BERDecEoid(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1EncodedOid,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x06 } else { tag }) else { return 0; };
    if len > u16::MAX as u32 {
        ASN1DecSetError(dec, ASN1_ERR_LARGE);
        return 0;
    }
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let p = crate::heap::alloc(bytes.len().max(1), false) as *mut u8;
    if p.is_null() { return 0; }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    std::ptr::write_unaligned(out, Asn1EncodedOid { length: bytes.len() as u16, _pad: [0; 3], value: p });
    1
}

pub unsafe extern "win64" fn ASN1BERDecUTCTime(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1UtcTime,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x17 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Ok(s) = std::str::from_utf8(&bytes) else { return 0; };
    if s.len() < 11 { return 0; }
    let p2 = |i: usize| s.get(i..i + 2).and_then(|x| x.parse::<u8>().ok());
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute)) = (p2(0), p2(2), p2(4), p2(6), p2(8)) else {
        return 0;
    };
    let second = if s.len() >= 13 { p2(10).unwrap_or(0) } else { 0 };
    std::ptr::write_unaligned(
        out,
        Asn1UtcTime { year, month, day, hour, minute, second, universal: 1, _pad: 0, diff: 0 },
    );
    1
}

pub unsafe extern "win64" fn ASN1BERDecGeneralizedTime(
    dec: *mut Asn1Decoding,
    tag: u32,
    out: *mut Asn1GeneralizedTime,
) -> i32 {
    if out.is_null() { return 0; }
    let Some(len) = dec_expect_tag_and_len(dec, if tag == 0 { 0x18 } else { tag }) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Ok(s) = std::str::from_utf8(&bytes) else { return 0; };
    if s.len() < 13 { return 0; }
    let Some(year) = s.get(0..4).and_then(|x| x.parse::<u16>().ok()) else { return 0; };
    let p2 = |i: usize| s.get(i..i + 2).and_then(|x| x.parse::<u8>().ok());
    let (Some(month), Some(day), Some(hour), Some(minute)) = (p2(4), p2(6), p2(8), p2(10)) else {
        return 0;
    };
    let second = if s.len() >= 15 { p2(12).unwrap_or(0) } else { 0 };
    std::ptr::write_unaligned(
        out,
        Asn1GeneralizedTime {
            year,
            month,
            day,
            hour,
            minute,
            second,
            _pad0: 0,
            millisecond: 0,
            universal: 1,
            _pad1: 0,
            diff: 0,
        },
    );
    1
}

pub unsafe extern "win64" fn ASN1BERDecOpenType(
    dec: *mut Asn1Decoding,
    out: *mut Asn1LenVal,
) -> i32 {
    if dec.is_null() || out.is_null() { return 0; }
    let d0 = std::ptr::read_unaligned(dec);
    let start = d0.pos;
    if ASN1BERDecSkip(dec) == 0 { return 0; }
    let d1 = std::ptr::read_unaligned(dec);
    let n = (d1.pos as usize).saturating_sub(start as usize);
    let p = crate::heap::alloc(n.max(1), false) as *mut u8;
    if p.is_null() { return 0; }
    std::ptr::copy_nonoverlapping(start, p, n);
    std::ptr::write_unaligned(out, Asn1LenVal { length: n as u32, _pad: 0, value: p });
    1
}

pub unsafe extern "win64" fn ASN1BERDecOpenType2(
    dec: *mut Asn1Decoding,
    out: *mut Asn1LenVal,
) -> i32 {
    if dec.is_null() || out.is_null() { return 0; }
    let d0 = std::ptr::read_unaligned(dec);
    let start = d0.pos;
    if ASN1BERDecSkip(dec) == 0 { return 0; }
    let d1 = std::ptr::read_unaligned(dec);
    let n = (d1.pos as usize).saturating_sub(start as usize);
    std::ptr::write_unaligned(out, Asn1LenVal { length: n as u32, _pad: 0, value: start });
    1
}

// ============================================================================
// CER Encoders
// ============================================================================

pub unsafe extern "win64" fn ASN1CEREncBitString(enc: *mut Asn1Encoding, tag: u32, len: u32, val: *const u8) -> i32 {
    ASN1BEREncBitString(enc, tag, len, val)
}
pub unsafe extern "win64" fn ASN1CEREncCharString(enc: *mut Asn1Encoding, tag: u32, len: u32, val: *const u8) -> i32 {
    ASN1BEREncCharString(enc, tag, len, val)
}
pub unsafe extern "win64" fn ASN1CEREncChar16String(enc: *mut Asn1Encoding, tag: u32, len: u32, val: *const u16) -> i32 {
    ASN1BEREncChar16String(enc, tag, len, val)
}
pub unsafe extern "win64" fn ASN1CEREncChar32String(enc: *mut Asn1Encoding, tag: u32, len: u32, val: *const u32) -> i32 {
    ASN1BEREncChar32String(enc, tag, len, val)
}
pub unsafe extern "win64" fn ASN1CEREncMultibyteString(enc: *mut Asn1Encoding, tag: u32, val: *const Asn1LenVal) -> i32 {
    ASN1BEREncMultibyteString(enc, tag, val)
}
pub unsafe extern "win64" fn ASN1CEREncZeroMultibyteString(enc: *mut Asn1Encoding, tag: u32, val: *const u8) -> i32 {
    ASN1BEREncZeroMultibyteString(enc, tag, val)
}
pub unsafe extern "win64" fn ASN1CEREncOctetString(enc: *mut Asn1Encoding, tag: u32, len: u32, val: *const u8) -> i32 {
    ASN1BEREncOctetString(enc, tag, len, val)
}
pub unsafe extern "win64" fn ASN1CEREncUTCTime(enc: *mut Asn1Encoding, tag: u32, val: *const Asn1UtcTime) -> i32 {
    ASN1BEREncUTCTime(enc, tag, val)
}
pub unsafe extern "win64" fn ASN1CEREncGeneralizedTime(enc: *mut Asn1Encoding, tag: u32, val: *const Asn1GeneralizedTime) -> i32 {
    ASN1BEREncGeneralizedTime(enc, tag, val)
}
pub unsafe extern "win64" fn ASN1CEREncBeginBlk(enc: *mut Asn1Encoding, _blk_type: u32, pp_blk: *mut *mut c_void) -> i32 {
    if enc.is_null() || pp_blk.is_null() { return 0; }
    std::ptr::write_unaligned(pp_blk, enc as *mut c_void);
    1
}
pub unsafe extern "win64" fn ASN1CEREncNewBlkElement(blk: *mut c_void, pp_enc: *mut *mut Asn1Encoding) -> i32 {
    if blk.is_null() || pp_enc.is_null() { return 0; }
    std::ptr::write_unaligned(pp_enc, blk as *mut Asn1Encoding);
    1
}
pub unsafe extern "win64" fn ASN1CEREncFlushBlkElement(_blk: *mut c_void) -> i32 { 1 }
pub unsafe extern "win64" fn ASN1CEREncEndBlk(_blk: *mut c_void) -> i32 { 1 }

// ============================================================================
// Comparison, Integer & Free Utilities
// ============================================================================

pub unsafe extern "win64" fn ASN1bitstring_cmp(a: *const Asn1LenVal, b: *const Asn1LenVal, ignore_zero: i32) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let va = std::ptr::read_unaligned(a);
    let vb = std::ptr::read_unaligned(b);
    let mut la = va.length;
    let mut lb = vb.length;
    if ignore_zero != 0 {
        ASN1BEREncRemoveZeroBits(&mut la, va.value);
        ASN1BEREncRemoveZeroBits(&mut lb, vb.value);
    }
    if la != lb { return if la < lb { -1 } else { 1 }; }
    if la == 0 { return 0; }
    if va.value.is_null() || vb.value.is_null() {
        return if va.value == vb.value { 0 } else if va.value.is_null() { -1 } else { 1 };
    }
    let sa = std::slice::from_raw_parts(va.value, ((la as usize) + 7) / 8);
    let sb = std::slice::from_raw_parts(vb.value, ((lb as usize) + 7) / 8);
    match sa.cmp(sb) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn ASN1bitstring_free(a: *mut Asn1LenVal) {
    if !a.is_null() {
        let mut v = std::ptr::read_unaligned(a);
        ASN1Free(v.value as *mut c_void);
        v.value = std::ptr::null_mut();
        v.length = 0;
        std::ptr::write_unaligned(a, v);
    }
}

pub unsafe extern "win64" fn ASN1octetstring_cmp(a: *const Asn1LenVal, b: *const Asn1LenVal) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let va = std::ptr::read_unaligned(a);
    let vb = std::ptr::read_unaligned(b);
    if va.length != vb.length { return if va.length < vb.length { -1 } else { 1 }; }
    if va.length == 0 { return 0; }
    if va.value.is_null() || vb.value.is_null() {
        return if va.value == vb.value { 0 } else if va.value.is_null() { -1 } else { 1 };
    }
    let sa = std::slice::from_raw_parts(va.value, va.length as usize);
    let sb = std::slice::from_raw_parts(vb.value, vb.length as usize);
    match sa.cmp(sb) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn ASN1octetstring_free(a: *mut Asn1LenVal) { ASN1bitstring_free(a); }

pub unsafe extern "win64" fn ASN1charstring_cmp(a: *const Asn1LenVal, b: *const Asn1LenVal) -> i32 {
    ASN1octetstring_cmp(a, b)
}
pub unsafe extern "win64" fn ASN1charstring_free(a: *mut Asn1LenVal) { ASN1bitstring_free(a); }

pub unsafe extern "win64" fn ASN1char16string_cmp(a: *const Asn1LenVal, b: *const Asn1LenVal) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let va = std::ptr::read_unaligned(a);
    let vb = std::ptr::read_unaligned(b);
    if va.length != vb.length { return if va.length < vb.length { -1 } else { 1 }; }
    if va.length == 0 { return 0; }
    if va.value.is_null() || vb.value.is_null() {
        return if va.value == vb.value { 0 } else if va.value.is_null() { -1 } else { 1 };
    }
    for i in 0..(va.length as usize) {
        let ca = std::ptr::read_unaligned((va.value as *const u16).add(i));
        let cb = std::ptr::read_unaligned((vb.value as *const u16).add(i));
        if ca != cb { return if ca < cb { -1 } else { 1 }; }
    }
    0
}
pub unsafe extern "win64" fn ASN1char16string_free(a: *mut Asn1LenVal) { ASN1bitstring_free(a); }

pub unsafe extern "win64" fn ASN1char32string_cmp(a: *const Asn1LenVal, b: *const Asn1LenVal) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let va = std::ptr::read_unaligned(a);
    let vb = std::ptr::read_unaligned(b);
    if va.length != vb.length { return if va.length < vb.length { -1 } else { 1 }; }
    if va.length == 0 { return 0; }
    if va.value.is_null() || vb.value.is_null() {
        return if va.value == vb.value { 0 } else if va.value.is_null() { -1 } else { 1 };
    }
    for i in 0..(va.length as usize) {
        let ca = std::ptr::read_unaligned((va.value as *const u32).add(i));
        let cb = std::ptr::read_unaligned((vb.value as *const u32).add(i));
        if ca != cb { return if ca < cb { -1 } else { 1 }; }
    }
    0
}
pub unsafe extern "win64" fn ASN1char32string_free(a: *mut Asn1LenVal) { ASN1bitstring_free(a); }

pub unsafe extern "win64" fn ASN1ztcharstring_cmp(a: *const *mut u8, b: *const *mut u8) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let sa = crate::strings::from_ansi(std::ptr::read_unaligned(a) as *const u8);
    let sb = crate::strings::from_ansi(std::ptr::read_unaligned(b) as *const u8);
    match sa.cmp(&sb) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}
pub unsafe extern "win64" fn ASN1ztcharstring_free(a: *mut *mut u8) {
    if !a.is_null() {
        ASN1Free(std::ptr::read_unaligned(a) as *mut c_void);
        std::ptr::write_unaligned(a, std::ptr::null_mut());
    }
}

pub unsafe extern "win64" fn ASN1ztchar16string_cmp(a: *const *mut u16, b: *const *mut u16) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let sa = crate::strings::wide_vec_unaligned(std::ptr::read_unaligned(a) as *const u16);
    let sb = crate::strings::wide_vec_unaligned(std::ptr::read_unaligned(b) as *const u16);
    match sa.cmp(&sb) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}
pub unsafe extern "win64" fn ASN1ztchar16string_free(a: *mut *mut u16) {
    if !a.is_null() {
        ASN1Free(std::ptr::read_unaligned(a) as *mut c_void);
        std::ptr::write_unaligned(a, std::ptr::null_mut());
    }
}
pub unsafe extern "win64" fn ASN1ztchar32string_free(a: *mut *mut u32) {
    if !a.is_null() {
        ASN1Free(std::ptr::read_unaligned(a) as *mut c_void);
        std::ptr::write_unaligned(a, std::ptr::null_mut());
    }
}
pub unsafe extern "win64" fn ASN1utf8string_free(a: *mut Asn1LenVal) { ASN1bitstring_free(a); }

pub unsafe extern "win64" fn ASN1objectidentifier_cmp(
    a: *const *mut Asn1OidNode,
    b: *const *mut Asn1OidNode,
) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let mut pa = std::ptr::read_unaligned(a);
    let mut pb = std::ptr::read_unaligned(b);
    while !pa.is_null() && !pb.is_null() {
        let na = std::ptr::read_unaligned(pa);
        let nb = std::ptr::read_unaligned(pb);
        if na.value != nb.value {
            return if na.value < nb.value { -1 } else { 1 };
        }
        pa = na.next;
        pb = nb.next;
    }
    if pa.is_null() && pb.is_null() { 0 } else if pa.is_null() { -1 } else { 1 }
}

pub unsafe extern "win64" fn ASN1objectidentifier_free(a: *mut *mut Asn1OidNode) {
    if a.is_null() { return; }
    let mut cur = std::ptr::read_unaligned(a);
    while !cur.is_null() {
        let next = std::ptr::read_unaligned(cur).next;
        ASN1Free(cur as *mut c_void);
        cur = next;
    }
    std::ptr::write_unaligned(a, std::ptr::null_mut());
}

pub unsafe extern "win64" fn ASN1objectidentifier2_cmp(a: *const Asn1Oid2, b: *const Asn1Oid2) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let oa = std::ptr::read_unaligned(a);
    let ob = std::ptr::read_unaligned(b);
    let ca = (oa.count as usize).min(16);
    let cb = (ob.count as usize).min(16);
    match oa.value[..ca].cmp(&ob.value[..cb]) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn ASN1open_cmp(a: *const Asn1LenVal, b: *const Asn1LenVal) -> i32 {
    ASN1octetstring_cmp(a, b)
}
pub unsafe extern "win64" fn ASN1open_free(a: *mut Asn1LenVal) { ASN1bitstring_free(a); }

pub unsafe extern "win64" fn ASN1utctime_cmp(a: *const Asn1UtcTime, b: *const Asn1UtcTime) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let ta = std::ptr::read_unaligned(a);
    let tb = std::ptr::read_unaligned(b);
    let ka = (ta.year, ta.month, ta.day, ta.hour, ta.minute, ta.second);
    let kb = (tb.year, tb.month, tb.day, tb.hour, tb.minute, tb.second);
    match ka.cmp(&kb) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn ASN1generalizedtime_cmp(
    a: *const Asn1GeneralizedTime,
    b: *const Asn1GeneralizedTime,
) -> i32 {
    if a.is_null() || b.is_null() { return if a == b { 0 } else { 1 }; }
    let ta = std::ptr::read_unaligned(a);
    let tb = std::ptr::read_unaligned(b);
    let ka = (ta.year, ta.month, ta.day, ta.hour, ta.minute, ta.second, ta.millisecond);
    let kb = (tb.year, tb.month, tb.day, tb.hour, tb.minute, tb.second, tb.millisecond);
    match ka.cmp(&kb) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn ASN1uint32_uoctets(val: u32) -> u32 {
    if val <= 0xFF { 1 } else if val <= 0xFFFF { 2 } else if val <= 0xFF_FFFF { 3 } else { 4 }
}

pub unsafe extern "win64" fn ASN1intx_uoctets(val: *const Asn1LenVal) -> u32 {
    if val.is_null() { return 0; }
    let v = std::ptr::read_unaligned(val);
    if v.length == 0 || v.value.is_null() { return 1; }
    let s = std::slice::from_raw_parts(v.value, v.length as usize);
    let mut i = 0usize;
    while i + 1 < s.len() && s[i] == 0 {
        i += 1;
    }
    (s.len() - i) as u32
}

pub unsafe extern "win64" fn ASN1intx_setuint32(dst: *mut Asn1LenVal, val: u32) {
    if dst.is_null() { return; }
    let body = encode_unsigned_int_bytes(val);
    let p = crate::heap::alloc(body.len(), false) as *mut u8;
    if p.is_null() { return; }
    std::ptr::copy_nonoverlapping(body.as_ptr(), p, body.len());
    std::ptr::write_unaligned(dst, Asn1LenVal { length: body.len() as u32, _pad: 0, value: p });
}

pub unsafe extern "win64" fn ASN1intxisuint32(val: *const Asn1LenVal) -> i32 {
    if val.is_null() { return 0; }
    let v = std::ptr::read_unaligned(val);
    if v.length == 0 || v.value.is_null() { return 1; }
    let s = std::slice::from_raw_parts(v.value, v.length as usize);
    if (s[0] & 0x80) != 0 { return 0; }
    match decode_unsigned_u64(s) {
        Some(n) if n <= u32::MAX as u64 => 1,
        _ => 0,
    }
}

pub unsafe extern "win64" fn ASN1intx2int32(val: *const Asn1LenVal) -> i32 {
    if val.is_null() { return 0; }
    let v = std::ptr::read_unaligned(val);
    if v.length == 0 || v.value.is_null() { return 0; }
    let s = std::slice::from_raw_parts(v.value, v.length as usize);
    decode_signed_i64(s).unwrap_or(0) as i32
}

pub unsafe extern "win64" fn ASN1intx2uint32(val: *const Asn1LenVal) -> u32 {
    if val.is_null() { return 0; }
    let v = std::ptr::read_unaligned(val);
    if v.length == 0 || v.value.is_null() { return 0; }
    let s = std::slice::from_raw_parts(v.value, v.length as usize);
    decode_unsigned_u64(s).unwrap_or(0) as u32
}

pub unsafe extern "win64" fn ASN1intx_add(
    dst: *mut Asn1LenVal,
    a: *const Asn1LenVal,
    b: *const Asn1LenVal,
) {
    let va = ASN1intx2int32(a) as i64;
    let vb = ASN1intx2int32(b) as i64;
    let res = (va + vb) as i32;
    let bytes = encode_signed_int_bytes(res);
    let p = crate::heap::alloc(bytes.len(), false) as *mut u8;
    if !p.is_null() && !dst.is_null() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        std::ptr::write_unaligned(dst, Asn1LenVal { length: bytes.len() as u32, _pad: 0, value: p });
    }
}

pub unsafe extern "win64" fn ASN1intx_sub(
    dst: *mut Asn1LenVal,
    a: *const Asn1LenVal,
    b: *const Asn1LenVal,
) {
    let va = ASN1intx2int32(a) as i64;
    let vb = ASN1intx2int32(b) as i64;
    let res = (va - vb) as i32;
    let bytes = encode_signed_int_bytes(res);
    let p = crate::heap::alloc(bytes.len(), false) as *mut u8;
    if !p.is_null() && !dst.is_null() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        std::ptr::write_unaligned(dst, Asn1LenVal { length: bytes.len() as u32, _pad: 0, value: p });
    }
}

pub unsafe extern "win64" fn ASN1intx_free(val: *mut Asn1LenVal) { ASN1bitstring_free(val); }

// ============================================================================
// PER Bit-level Primitives & Remaining msasn1.spec Surface
// ============================================================================

pub unsafe extern "win64" fn ASN1PEREncAlignment(enc: *mut Asn1Encoding) -> i32 {
    if enc.is_null() { return 0; }
    let mut e = std::ptr::read_unaligned(enc);
    if e.bit != 0 {
        if !enc_ensure(enc, 1) { return 0; }
        e = std::ptr::read_unaligned(enc);
        e.bit = 0;
        e.pos = e.pos.add(1);
        e.len = (e.pos as usize).saturating_sub(e.buf as usize) as u32;
        std::ptr::write_unaligned(enc, e);
    }
    1
}

pub unsafe extern "win64" fn ASN1PERDecAlignment(dec: *mut Asn1Decoding) -> i32 {
    if dec.is_null() { return 0; }
    let mut d = std::ptr::read_unaligned(dec);
    if d.bit != 0 {
        d.bit = 0;
        if dec_remaining(dec) == 0 { return 0; }
        d.pos = d.pos.add(1);
        d.len = (d.pos as usize).saturating_sub(d.buf as usize) as u32;
        std::ptr::write_unaligned(dec, d);
    }
    1
}

pub unsafe extern "win64" fn ASN1PEREncBit(enc: *mut Asn1Encoding, val: u32) -> i32 {
    if !enc_ensure(enc, 1) { return 0; }
    let mut e = std::ptr::read_unaligned(enc);
    let cur = if e.bit == 0 { 0u8 } else { std::ptr::read_unaligned(e.pos) };
    let updated = if val != 0 { cur | (1u8 << (7 - e.bit)) } else { cur & !(1u8 << (7 - e.bit)) };
    std::ptr::write_unaligned(e.pos, updated);
    e.bit += 1;
    if e.bit >= 8 {
        e.bit = 0;
        e.pos = e.pos.add(1);
        e.len = (e.pos as usize).saturating_sub(e.buf as usize) as u32;
    }
    std::ptr::write_unaligned(enc, e);
    1
}

pub unsafe extern "win64" fn ASN1PERDecBit(dec: *mut Asn1Decoding, out: *mut u32) -> i32 {
    if dec.is_null() || out.is_null() || dec_remaining(dec) == 0 { return 0; }
    let mut d = std::ptr::read_unaligned(dec);
    let b = std::ptr::read_unaligned(d.pos);
    let bit = ((b >> (7 - d.bit)) & 1) as u32;
    d.bit += 1;
    if d.bit >= 8 {
        d.bit = 0;
        d.pos = d.pos.add(1);
        d.len = (d.pos as usize).saturating_sub(d.buf as usize) as u32;
    }
    std::ptr::write_unaligned(dec, d);
    std::ptr::write_unaligned(out, bit);
    1
}

pub unsafe extern "win64" fn ASN1PEREncBits(enc: *mut Asn1Encoding, nbits: u32, val: *const u8) -> i32 {
    if nbits > 0 && val.is_null() { return 0; }
    for i in 0..(nbits as usize) {
        let b = std::ptr::read_unaligned(val.add(i / 8));
        let bit = ((b >> (7 - (i % 8))) & 1) as u32;
        if ASN1PEREncBit(enc, bit) == 0 { return 0; }
    }
    1
}

pub unsafe extern "win64" fn ASN1PERDecBits(dec: *mut Asn1Decoding, nbits: u32, out: *mut u8) -> i32 {
    if nbits > 0 && out.is_null() { return 0; }
    let nbytes = ((nbits as usize) + 7) / 8;
    if nbytes > 0 {
        std::ptr::write_bytes(out, 0, nbytes);
    }
    for i in 0..(nbits as usize) {
        let mut bit = 0u32;
        if ASN1PERDecBit(dec, &mut bit) == 0 { return 0; }
        if bit != 0 {
            let cur = std::ptr::read_unaligned(out.add(i / 8));
            std::ptr::write_unaligned(out.add(i / 8), cur | (1u8 << (7 - (i % 8))));
        }
    }
    1
}

pub unsafe extern "win64" fn ASN1PEREncBitVal(enc: *mut Asn1Encoding, nbits: u32, val: u32) -> i32 {
    if nbits > 32 {
        ASN1EncSetError(enc, ASN1_ERR_BADARGS);
        return 0;
    }
    for i in (0..nbits).rev() {
        if ASN1PEREncBit(enc, (val >> i) & 1) == 0 { return 0; }
    }
    1
}

pub unsafe extern "win64" fn ASN1PEREncBoolean(enc: *mut Asn1Encoding, val: u8) -> i32 {
    ASN1PEREncBit(enc, if val != 0 { 1 } else { 0 })
}

pub unsafe extern "win64" fn ASN1PERDecBoolean(dec: *mut Asn1Decoding, out: *mut u8) -> i32 {
    if out.is_null() { return 0; }
    let mut bit = 0u32;
    if ASN1PERDecBit(dec, &mut bit) == 0 { return 0; }
    std::ptr::write_unaligned(out, bit as u8);
    1
}

pub unsafe extern "win64" fn ASN1PEREncFlush(enc: *mut Asn1Encoding) -> i32 {
    ASN1PEREncAlignment(enc)
}

pub unsafe extern "win64" fn ASN1PERDecFlush(dec: *mut Asn1Decoding) -> i32 {
    ASN1PERDecAlignment(dec)
}

pub unsafe extern "win64" fn ASN1PEREncOctets(enc: *mut Asn1Encoding, len: u32, val: *const u8) -> i32 {
    if ASN1PEREncAlignment(enc) == 0 { return 0; }
    if len == 0 { return 1; }
    if val.is_null() { return 0; }
    enc_put_bytes(enc, std::slice::from_raw_parts(val, len as usize))
}

pub unsafe extern "win64" fn ASN1PEREncZero(enc: *mut Asn1Encoding, nbits: u32) -> i32 {
    for _ in 0..nbits {
        if ASN1PEREncBit(enc, 0) == 0 { return 0; }
    }
    1
}

pub unsafe extern "win64" fn ASN1PERDecSkipBits(dec: *mut Asn1Decoding, nbits: u32) -> i32 {
    let mut dummy = 0u32;
    for _ in 0..nbits {
        if ASN1PERDecBit(dec, &mut dummy) == 0 { return 0; }
    }
    1
}

pub unsafe extern "win64" fn ASN1PERDecDouble(dec: *mut Asn1Decoding, out: *mut f64) -> i32 {
    if dec.is_null() || out.is_null() { return 0; }
    let Some((len, _)) = decode_ber_length_inner(dec) else { return 0; };
    let Some(bytes) = dec_take(dec, len as usize) else { return 0; };
    let Some(v) = decode_real_double(&bytes) else { return 0; };
    std::ptr::write_unaligned(out, v);
    1
}

pub unsafe extern "win64" fn ASN1PEREncRemoveZeroBits(p_bit_len: *mut u32, val: *const u8) -> i32 {
    ASN1BEREncRemoveZeroBits(p_bit_len, val)
}

pub unsafe extern "win64" fn ASN1PERFreeSeqOf(_p: *mut c_void, _n: u32) {}

macro_rules! per_dec_nyi {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name(dec: *mut Asn1Decoding) -> i32 {
                ASN1DecSetError(dec, ASN1_ERR_NYI);
                0
            }
        )*
    };
}

macro_rules! per_enc_nyi {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name(enc: *mut Asn1Encoding) -> i32 {
                ASN1EncSetError(enc, ASN1_ERR_NYI);
                0
            }
        )*
    };
}

// @exports ASN1PERDecChar16String ASN1PERDecChar32String ASN1PERDecCharString ASN1PERDecCharStringNoAlloc ASN1PERDecComplexChoice ASN1PERDecExtension ASN1PERDecFragmented ASN1PERDecFragmentedChar16String ASN1PERDecFragmentedChar32String ASN1PERDecFragmentedCharString ASN1PERDecFragmentedExtension ASN1PERDecFragmentedIntx ASN1PERDecFragmentedLength ASN1PERDecFragmentedTableChar16String ASN1PERDecFragmentedTableChar32String ASN1PERDecFragmentedTableCharString ASN1PERDecFragmentedUIntx ASN1PERDecFragmentedZeroChar16String ASN1PERDecFragmentedZeroChar32String ASN1PERDecFragmentedZeroCharString ASN1PERDecFragmentedZeroTableChar16String ASN1PERDecFragmentedZeroTableChar32String ASN1PERDecFragmentedZeroTableCharString ASN1PERDecGeneralizedTime ASN1PERDecInteger ASN1PERDecMultibyteString ASN1PERDecN16Val ASN1PERDecN32Val ASN1PERDecN8Val ASN1PERDecNormallySmallExtension ASN1PERDecObjectIdentifier ASN1PERDecObjectIdentifier2 ASN1PERDecOctetString_FixedSize ASN1PERDecOctetString_FixedSizeEx ASN1PERDecOctetString_NoSize ASN1PERDecOctetString_VarSize ASN1PERDecOctetString_VarSizeEx ASN1PERDecS16Val ASN1PERDecS32Val ASN1PERDecS8Val ASN1PERDecSXVal ASN1PERDecSeqOf_NoSize ASN1PERDecSeqOf_VarSize ASN1PERDecSimpleChoice ASN1PERDecSimpleChoiceEx ASN1PERDecSkipFragmented ASN1PERDecSkipNormallySmall ASN1PERDecSkipNormallySmallExtension ASN1PERDecSkipNormallySmallExtensionFragmented ASN1PERDecTableChar16String ASN1PERDecTableChar32String ASN1PERDecTableCharString ASN1PERDecTableCharStringNoAlloc ASN1PERDecU16Val ASN1PERDecU32Val ASN1PERDecU8Val ASN1PERDecUTCTime ASN1PERDecUXVal ASN1PERDecUnsignedInteger ASN1PERDecUnsignedShort ASN1PERDecZeroChar16String ASN1PERDecZeroChar32String ASN1PERDecZeroCharString ASN1PERDecZeroCharStringNoAlloc ASN1PERDecZeroTableChar16String ASN1PERDecZeroTableChar32String ASN1PERDecZeroTableCharString ASN1PERDecZeroTableCharStringNoAlloc
per_dec_nyi!(
    ASN1PERDecChar16String,
    ASN1PERDecChar32String,
    ASN1PERDecCharString,
    ASN1PERDecCharStringNoAlloc,
    ASN1PERDecComplexChoice,
    ASN1PERDecExtension,
    ASN1PERDecFragmented,
    ASN1PERDecFragmentedChar16String,
    ASN1PERDecFragmentedChar32String,
    ASN1PERDecFragmentedCharString,
    ASN1PERDecFragmentedExtension,
    ASN1PERDecFragmentedIntx,
    ASN1PERDecFragmentedLength,
    ASN1PERDecFragmentedTableChar16String,
    ASN1PERDecFragmentedTableChar32String,
    ASN1PERDecFragmentedTableCharString,
    ASN1PERDecFragmentedUIntx,
    ASN1PERDecFragmentedZeroChar16String,
    ASN1PERDecFragmentedZeroChar32String,
    ASN1PERDecFragmentedZeroCharString,
    ASN1PERDecFragmentedZeroTableChar16String,
    ASN1PERDecFragmentedZeroTableChar32String,
    ASN1PERDecFragmentedZeroTableCharString,
    ASN1PERDecGeneralizedTime,
    ASN1PERDecInteger,
    ASN1PERDecMultibyteString,
    ASN1PERDecN16Val,
    ASN1PERDecN32Val,
    ASN1PERDecN8Val,
    ASN1PERDecNormallySmallExtension,
    ASN1PERDecObjectIdentifier,
    ASN1PERDecObjectIdentifier2,
    ASN1PERDecOctetString_FixedSize,
    ASN1PERDecOctetString_FixedSizeEx,
    ASN1PERDecOctetString_NoSize,
    ASN1PERDecOctetString_VarSize,
    ASN1PERDecOctetString_VarSizeEx,
    ASN1PERDecS16Val,
    ASN1PERDecS32Val,
    ASN1PERDecS8Val,
    ASN1PERDecSXVal,
    ASN1PERDecSeqOf_NoSize,
    ASN1PERDecSeqOf_VarSize,
    ASN1PERDecSimpleChoice,
    ASN1PERDecSimpleChoiceEx,
    ASN1PERDecSkipFragmented,
    ASN1PERDecSkipNormallySmall,
    ASN1PERDecSkipNormallySmallExtension,
    ASN1PERDecSkipNormallySmallExtensionFragmented,
    ASN1PERDecTableChar16String,
    ASN1PERDecTableChar32String,
    ASN1PERDecTableCharString,
    ASN1PERDecTableCharStringNoAlloc,
    ASN1PERDecU16Val,
    ASN1PERDecU32Val,
    ASN1PERDecU8Val,
    ASN1PERDecUTCTime,
    ASN1PERDecUXVal,
    ASN1PERDecUnsignedInteger,
    ASN1PERDecUnsignedShort,
    ASN1PERDecZeroChar16String,
    ASN1PERDecZeroChar32String,
    ASN1PERDecZeroCharString,
    ASN1PERDecZeroCharStringNoAlloc,
    ASN1PERDecZeroTableChar16String,
    ASN1PERDecZeroTableChar32String,
    ASN1PERDecZeroTableCharString,
    ASN1PERDecZeroTableCharStringNoAlloc,
);

// @exports ASN1PEREncBitIntx ASN1PEREncChar16String ASN1PEREncChar32String ASN1PEREncCharString ASN1PEREncCheckExtensions ASN1PEREncComplexChoice ASN1PEREncExtensionBitClear ASN1PEREncExtensionBitSet ASN1PEREncFlushFragmentedToParent ASN1PEREncFragmented ASN1PEREncFragmentedChar16String ASN1PEREncFragmentedChar32String ASN1PEREncFragmentedCharString ASN1PEREncFragmentedIntx ASN1PEREncFragmentedLength ASN1PEREncFragmentedTableChar16String ASN1PEREncFragmentedTableChar32String ASN1PEREncFragmentedTableCharString ASN1PEREncFragmentedUIntx ASN1PEREncGeneralizedTime ASN1PEREncInteger ASN1PEREncMultibyteString ASN1PEREncNormallySmall ASN1PEREncNormallySmallBits ASN1PEREncObjectIdentifier ASN1PEREncObjectIdentifier2 ASN1PEREncOctetString_FixedSize ASN1PEREncOctetString_FixedSizeEx ASN1PEREncOctetString_NoSize ASN1PEREncOctetString_VarSize ASN1PEREncOctetString_VarSizeEx ASN1PEREncSeqOf_NoSize ASN1PEREncSeqOf_VarSize ASN1PEREncSimpleChoice ASN1PEREncSimpleChoiceEx ASN1PEREncTableChar16String ASN1PEREncTableChar32String ASN1PEREncTableCharString ASN1PEREncUTCTime ASN1PEREncUnsignedInteger ASN1PEREncUnsignedShort
per_enc_nyi!(
    ASN1PEREncBitIntx,
    ASN1PEREncChar16String,
    ASN1PEREncChar32String,
    ASN1PEREncCharString,
    ASN1PEREncCheckExtensions,
    ASN1PEREncComplexChoice,
    ASN1PEREncExtensionBitClear,
    ASN1PEREncExtensionBitSet,
    ASN1PEREncFlushFragmentedToParent,
    ASN1PEREncFragmented,
    ASN1PEREncFragmentedChar16String,
    ASN1PEREncFragmentedChar32String,
    ASN1PEREncFragmentedCharString,
    ASN1PEREncFragmentedIntx,
    ASN1PEREncFragmentedLength,
    ASN1PEREncFragmentedTableChar16String,
    ASN1PEREncFragmentedTableChar32String,
    ASN1PEREncFragmentedTableCharString,
    ASN1PEREncFragmentedUIntx,
    ASN1PEREncGeneralizedTime,
    ASN1PEREncInteger,
    ASN1PEREncMultibyteString,
    ASN1PEREncNormallySmall,
    ASN1PEREncNormallySmallBits,
    ASN1PEREncObjectIdentifier,
    ASN1PEREncObjectIdentifier2,
    ASN1PEREncOctetString_FixedSize,
    ASN1PEREncOctetString_FixedSizeEx,
    ASN1PEREncOctetString_NoSize,
    ASN1PEREncOctetString_VarSize,
    ASN1PEREncOctetString_VarSizeEx,
    ASN1PEREncSeqOf_NoSize,
    ASN1PEREncSeqOf_VarSize,
    ASN1PEREncSimpleChoice,
    ASN1PEREncSimpleChoiceEx,
    ASN1PEREncTableChar16String,
    ASN1PEREncTableChar32String,
    ASN1PEREncTableCharString,
    ASN1PEREncUTCTime,
    ASN1PEREncUnsignedInteger,
    ASN1PEREncUnsignedShort,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ber_oid_preserves_full_unsigned_arcs_and_rejects_invalid_groups() {
        for arcs in [[0, 39, 0], [1, 39, 127], [2, 999, 128], [2, u32::MAX, u32::MAX]] {
            let encoded = encode_oid_arcs(&arcs).unwrap();
            assert_eq!(decode_oid_arcs(&encoded).unwrap(), arcs);
        }
        assert_eq!(encode_oid_arcs(&[2, 999, 3]).unwrap(), [0x88, 0x37, 3]);
        assert!(encode_oid_arcs(&[1, 40]).is_none());
        assert!(decode_oid_arcs(&[0x80, 0x2a]).is_none());
        assert!(decode_oid_arcs(&[0x2a, 0x80, 1]).is_none());
        assert!(decode_oid_arcs(&[0x2a, 0x81]).is_none());
        assert!(decode_oid_arcs(&[0x2a, 0x90, 0x80, 0x80, 0x80, 0]).is_none());
        unsafe {
            let mut enc: Asn1Encoding = std::mem::zeroed();
            let mut oid = Asn1Oid2 { count: 17, _pad: 0, value: [0; 16] };
            oid.value[0] = 2;
            assert_eq!(ASN1BEREncObjectIdentifier2(&mut enc, 0, &oid), 0);
            assert_eq!(enc.err, ASN1_ERR_LARGE);
            let mut eoid: Asn1EncodedOid = std::mem::zeroed();
            assert_eq!(ASN1BERDotVal2Eoid(&mut enc, b"1.+3.6\0".as_ptr(), &mut eoid), 0);
            assert_eq!(enc.err, ASN1_ERR_CORRUPT);
            assert!(eoid.value.is_null());
        }
    }

    #[test]
    fn module_encoder_decoder_and_ber_roundtrip() {
        unsafe {
            let encfn = [0usize];
            let decfn = [0usize];
            let freefn = [0usize];
            let sizes = [0u32];

            assert!(ASN1_CreateModule(0, 0, 0, 0, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0).is_null());

            let module = ASN1_CreateModule(
                0x0001_0000,
                0x0400, // ASN1_BER_RULE_DER
                0x1000,
                1,
                encfn.as_ptr(),
                decfn.as_ptr(),
                freefn.as_ptr(),
                sizes.as_ptr(),
                0x6173_6E31,
            );
            assert!(!module.is_null());

            let mut enc: *mut Asn1Encoding = std::ptr::null_mut();
            assert_eq!(ASN1_CreateEncoder(module, &mut enc, std::ptr::null_mut(), 0, std::ptr::null_mut()), ASN1_SUCCESS);
            assert_eq!((*enc).magic, ASN1_ENC_MAGIC);

            // Encode Bool, S32, U32, OctetString, BitString, OID2, Double, Null
            assert_eq!(ASN1BEREncBool(enc, 0x01, 1), 1);
            assert_eq!(ASN1BEREncS32(enc, 0x02, -12345), 1);
            assert_eq!(ASN1BEREncU32(enc, 0x02, 0x0012_3456), 1);
            assert_eq!(ASN1BEREncOctetString(enc, 0x04, 5, b"hello".as_ptr()), 1);
            let bits = [0b1011_0000u8];
            assert_eq!(ASN1BEREncBitString(enc, 0x03, 4, bits.as_ptr()), 1);
            let oid = Asn1Oid2 { count: 7, _pad: 0, value: [1, 2, 840, 113549, 1, 1, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0] };
            assert_eq!(ASN1BEREncObjectIdentifier2(enc, 0x06, &oid), 1);
            assert_eq!(asn1_ber_enc_double_impl(enc, 0x09, 3.5), 1);
            assert_eq!(ASN1BEREncNull(enc, 0x05), 1);

            let encoded_len = (*enc).len;
            let encoded_buf = (*enc).buf;
            assert!(encoded_len > 20);

            // Decode everything back
            let mut dec: *mut Asn1Decoding = std::ptr::null_mut();
            assert_eq!(ASN1_CreateDecoder(module, &mut dec, encoded_buf, encoded_len, std::ptr::null_mut()), ASN1_SUCCESS);
            assert_eq!((*dec).magic, ASN1_DEC_MAGIC);

            let mut b = 0u8;
            assert_eq!(ASN1BERDecBool(dec, 0x01, &mut b), 1);
            assert_eq!(b, 1);

            let mut s32 = 0i32;
            assert_eq!(ASN1BERDecS32Val(dec, 0x02, &mut s32), 1);
            assert_eq!(s32, -12345);

            let mut u32v = 0u32;
            assert_eq!(ASN1BERDecU32Val(dec, 0x02, &mut u32v), 1);
            assert_eq!(u32v, 0x0012_3456);

            let mut os = Asn1LenVal { length: 0, _pad: 0, value: std::ptr::null_mut() };
            assert_eq!(ASN1BERDecOctetString(dec, 0x04, &mut os), 1);
            assert_eq!(os.length, 5);
            assert_eq!(std::slice::from_raw_parts(os.value, 5), b"hello");
            ASN1octetstring_free(&mut os);

            let mut bs = Asn1LenVal { length: 0, _pad: 0, value: std::ptr::null_mut() };
            assert_eq!(ASN1BERDecBitString(dec, 0x03, &mut bs), 1);
            assert_eq!(bs.length, 4);
            assert_eq!(*bs.value, 0b1011_0000);
            ASN1bitstring_free(&mut bs);

            let mut oid_dec = Asn1Oid2 { count: 0, _pad: 0, value: [0; 16] };
            assert_eq!(ASN1BERDecObjectIdentifier2(dec, 0x06, &mut oid_dec), 1);
            assert_eq!(ASN1objectidentifier2_cmp(&oid, &oid_dec), 0);

            let mut dbl = 0.0f64;
            assert_eq!(ASN1BERDecDouble(dec, 0x09, &mut dbl), 1);
            assert!((dbl - 3.5).abs() < 1e-12);

            assert_eq!(ASN1BERDecNull(dec, 0x05), 1);

            // EOID dot-string roundtrip
            let mut eoid = Asn1EncodedOid { length: 0, _pad: [0; 3], value: std::ptr::null_mut() };
            assert_eq!(ASN1BERDotVal2Eoid(enc, b"1.2.840.113549.1.1.11\0".as_ptr(), &mut eoid), 1);
            let mut dot_out: *mut u8 = std::ptr::null_mut();
            assert_eq!(ASN1BEREoid2DotVal(dec, &eoid, &mut dot_out), 1);
            assert_eq!(crate::strings::from_ansi(dot_out), "1.2.840.113549.1.1.11");
            ASN1Free(dot_out as *mut c_void);
            ASN1BEREoid_free(&mut eoid);

            ASN1_CloseDecoder(dec);
            ASN1_CloseEncoder2(enc);
            ASN1_CloseModule(module);
        }
    }

    #[test]
    fn per_bits_and_intx_helpers() {
        unsafe {
            let mut buf = [0u8; 32];
            let mut enc = Asn1Encoding {
                magic: ASN1_ENC_MAGIC,
                version: 0,
                module: std::ptr::null_mut(),
                buf: buf.as_mut_ptr(),
                size: 32,
                len: 0,
                err: ASN1_SUCCESS,
                bit: 0,
                pos: buf.as_mut_ptr(),
                cb_extra_header: 0,
                e_rule: 1,
                dw_flags: ASN1ENCODE_SETBUFFER,
                _pad: 0,
            };
            assert_eq!(ASN1PEREncBoolean(&mut enc, 1), 1);
            assert_eq!(ASN1PEREncBitVal(&mut enc, 5, 0b10101), 1);
            assert_eq!(ASN1PEREncFlush(&mut enc), 1);
            assert_eq!(enc.len, 1);
            assert_eq!(buf[0], 0b1101_0100);

            let mut dec = Asn1Decoding {
                magic: ASN1_DEC_MAGIC,
                version: 0,
                module: std::ptr::null_mut(),
                buf: buf.as_mut_ptr(),
                size: 1,
                len: 0,
                err: ASN1_SUCCESS,
                bit: 0,
                pos: buf.as_mut_ptr(),
                e_rule: 1,
                dw_flags: ASN1DECODE_SETBUFFER,
            };
            let mut flag = 0u8;
            assert_eq!(ASN1PERDecBoolean(&mut dec, &mut flag), 1);
            assert_eq!(flag, 1);

            let mut ix = Asn1LenVal { length: 0, _pad: 0, value: std::ptr::null_mut() };
            ASN1intx_setuint32(&mut ix, 0x0102_0304);
            assert_eq!(ASN1intxisuint32(&ix), 1);
            assert_eq!(ASN1intx2uint32(&ix), 0x0102_0304);
            assert_eq!(ASN1intx_uoctets(&ix), 4);
            ASN1intx_free(&mut ix);

            // nbits > 32 must fail cleanly without shift overflow
            assert_eq!(ASN1PEREncBitVal(&mut enc, 33, 0xFF), 0);
            assert_eq!(enc.err, ASN1_ERR_BADARGS);
        }
    }

    #[test]
    fn ber_edge_cases_bitstring2_explicit_tag_indef_and_null_cmp() {
        unsafe {
            // 1) ASN1BERDecBitString2 rejects len == 1 with non-zero unused bits (no underflow)
            let mut bad_bs = [0x03u8, 0x01, 0x03];
            let mut dec = Asn1Decoding {
                magic: ASN1_DEC_MAGIC,
                version: 0,
                module: std::ptr::null_mut(),
                buf: bad_bs.as_mut_ptr(),
                size: bad_bs.len() as u32,
                len: 0,
                err: ASN1_SUCCESS,
                bit: 0,
                pos: bad_bs.as_mut_ptr(),
                e_rule: ASN1_BER_RULE,
                dw_flags: ASN1DECODE_SETBUFFER,
            };
            let mut out = Asn1LenVal { length: 0, _pad: 0, value: std::ptr::null_mut() };
            assert_eq!(ASN1BERDecBitString2(&mut dec, 0x03, &mut out), 0);
            assert_eq!(dec.err, ASN1_ERR_CORRUPT);

            // 2) Indefinite-length explicit tag (>= 128 byte body) roundtrips via NotEndOfContents / EndOfContents
            let enc_fn: [usize; 1] = [0];
            let dec_fn: [usize; 1] = [0];
            let free_fn: [usize; 1] = [0];
            let sizes: [u32; 1] = [16];
            let module = ASN1_CreateModule(
                0x0001_0000,
                ASN1_BER_RULE,
                0,
                1,
                enc_fn.as_ptr(),
                dec_fn.as_ptr(),
                free_fn.as_ptr(),
                sizes.as_ptr(),
                0x6173_6E31,
            );
            let mut enc: *mut Asn1Encoding = std::ptr::null_mut();
            assert_eq!(ASN1_CreateEncoder(module, &mut enc, std::ptr::null_mut(), 0, std::ptr::null_mut()), ASN1_SUCCESS);
            let mut len_off = 0u32;
            assert_eq!(ASN1BEREncExplicitTag(enc, 0x30, &mut len_off), 1);
            let payload = [0xABu8; 160];
            assert_eq!(ASN1BEREncOctetString(enc, 0x04, payload.len() as u32, payload.as_ptr()), 1);
            assert_eq!(ASN1BEREncEndOfContents(enc, len_off), 1);
            // Verify indefinite-length marker 0x80 was preserved for >=128-byte payload
            assert_eq!(std::ptr::read_unaligned((*enc).buf.add(len_off as usize)), 0x80);

            let mut dec2: *mut Asn1Decoding = std::ptr::null_mut();
            assert_eq!(ASN1_CreateDecoder(module, &mut dec2, (*enc).buf, (*enc).len, std::ptr::null_mut()), ASN1_SUCCESS);
            let mut dd: *mut Asn1Decoding = std::ptr::null_mut();
            let mut di: *mut u8 = 1usize as *mut u8;
            assert_eq!(ASN1BERDecExplicitTag(dec2, 0x30, &mut dd, &mut di), 1);
            assert!(di.is_null(), "indefinite-length explicit tag must produce null di");
            assert_eq!(ASN1BERDecNotEndOfContents(dd, di), 1);
            let mut os = Asn1LenVal { length: 0, _pad: 0, value: std::ptr::null_mut() };
            assert_eq!(ASN1BERDecOctetString(dd, 0x04, &mut os), 1);
            assert_eq!(os.length, 160);
            assert_eq!(std::slice::from_raw_parts(os.value, 160), &payload);
            ASN1octetstring_free(&mut os);
            assert_eq!(ASN1BERDecNotEndOfContents(dd, di), 0);
            assert_eq!(ASN1BERDecEndOfContents(dec2, dd, di), 1);
            ASN1_CloseDecoder(dec2);
            ASN1_CloseEncoder2(enc);
            ASN1_CloseModule(module);

            // 3) Definite-length explicit tag whose length exceeds remaining input fails cleanly
            let mut trunc = [0x30u8, 0x10, 0x05, 0x00];
            let mut dec3 = Asn1Decoding {
                magic: ASN1_DEC_MAGIC,
                version: 0,
                module: std::ptr::null_mut(),
                buf: trunc.as_mut_ptr(),
                size: trunc.len() as u32,
                len: 0,
                err: ASN1_SUCCESS,
                bit: 0,
                pos: trunc.as_mut_ptr(),
                e_rule: ASN1_BER_RULE,
                dw_flags: ASN1DECODE_SETBUFFER,
            };
            let mut di3: *mut u8 = std::ptr::null_mut();
            assert_eq!(ASN1BERDecExplicitTag(&mut dec3, 0x30, std::ptr::null_mut(), &mut di3), 0);
            assert_eq!(dec3.err, ASN1_ERR_EOD);

            // 4) *_cmp handle null value with non-zero length without UB/panic
            let mut raw = [1u8, 2, 3, 4];
            let null_lv = Asn1LenVal { length: 1, _pad: 0, value: std::ptr::null_mut() };
            let real_lv = Asn1LenVal { length: 1, _pad: 0, value: raw.as_mut_ptr() };
            assert_eq!(ASN1bitstring_cmp(&null_lv, &null_lv, 0), 0);
            assert_eq!(ASN1bitstring_cmp(&null_lv, &real_lv, 0), -1);
            assert_eq!(ASN1bitstring_cmp(&real_lv, &null_lv, 0), 1);
            assert_eq!(ASN1octetstring_cmp(&null_lv, &real_lv), -1);
            assert_eq!(ASN1char16string_cmp(&null_lv, &real_lv), -1);
            assert_eq!(ASN1char32string_cmp(&null_lv, &real_lv), -1);

            // 5) Extreme REAL exponent with base 16 (base_shift = 4) saturates without overflow panic
            // Header: binary (0x80) | base 16 (0x20) | 3+ byte exp length (0x03), exp_len=4, exp=i32::MIN, mant=1
            let extreme_real = [0xA3u8, 0x04, 0x80, 0x00, 0x00, 0x00, 0x01];
            let decoded = decode_real_double(&extreme_real).unwrap();
            assert_eq!(decoded, 0.0);
        }
    }
}
