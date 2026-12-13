//! Opt-in native PC range -> guest instruction RVA/form mappings, `.pcmap` sidecar codec,
//! and backward-compatible on-demand mapping for existing `.aot` images.
//!
//! Design invariants:
//! - Existing `.aot` binary format (`v5`–`v9`) and `AotKey` / `aot_knob_bits()` stay unchanged.
//! - Opt-in `.pcmap` sidecars live in a dedicated `<PORT_AOT_DIR>/pcmap/` subdirectory,
//!   strictly keyed and validated against the full `AotKey` (`image_hash`, `image_base`,
//!   `image_size`, `codegen_hash`, `knobs`) plus `H128::checksum64`.
//! - When no `.pcmap` sidecar exists for a loaded `.aot` image (existing AOT caches built
//!   with profiling disabled), sampled blocks are mapped on demand by re-translating only the
//!   queried block with span recording and verifying against the block's loaded/stored code.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use iced_x86::{Decoder, DecoderOptions, Formatter, IntelFormatter};

use crate::emu::jit;
use crate::emu::BlockCache;

use super::builder::split_and_rebase_block;
use super::format::{
    codegen_hash, decode_with_version, write_atomic, AotKey, BlockEnt, Image, H128,
    BUILD_VBASE, FORMAT_VERSION,
};
use super::{cache_dir, env_u32_any, fallback_cache_dirs_for};

pub use crate::emu::jit::{NativeInsnSpan, NativeSpanKind, NativeSpanSection};

/// Current binary's AOT codegen identity hash.
pub fn current_codegen_hash() -> u64 {
    codegen_hash()
}
const PCMAP_MAGIC: [u8; 8] = *b"PTPCMAP\x01";
const PCMAP_VERSION: u32 = 1;

/// `PORT_AOT_PCMAP=1`: opt-in emission of separate `.pcmap` sidecars during AOT builds/prewarms.
/// Default OFF (`0`) so normal builds have zero overhead and produce zero extra files.
pub fn pcmap_emit_enabled() -> bool {
    static FORCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    FORCE.load(std::sync::atomic::Ordering::Acquire)
        || env_u32_any(&["PORT_AOT_PCMAP"], 0) != 0
}

static FORCE_PCMAP_EMIT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Programmatically enable opt-in `.pcmap` sidecar emission (e.g. `port-runner --aot-pcmap`).
pub fn enable_pcmap_emit() {
    FORCE_PCMAP_EMIT.store(true, std::sync::atomic::Ordering::Release);
}

#[inline]
pub(super) fn should_emit_pcmap() -> bool {
    FORCE_PCMAP_EMIT.load(std::sync::atomic::Ordering::Acquire) || pcmap_emit_enabled()
}

/// Complete identity of a live or on-disk AOT image, binding every native PC sample back
/// to the exact `.aot` file, mapped PE image fingerprint, codegen version, and knob vector.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AotModuleIdentity {
    pub module: String,
    pub aot_file: String,
    pub key_id: u64,
    pub format_version: u32,
    pub image_hash: [u64; 2],
    pub image_base: u64,
    pub image_size: u64,
    pub codegen_hash: u64,
    pub knobs: u64,
}

impl AotModuleIdentity {
    pub(super) fn from_key(name: &str, key: &AotKey, format_version: u32) -> Self {
        let key_id = key.id();
        Self {
            module: name.to_string(),
            aot_file: format!("{name}-{key_id:016x}.aot"),
            key_id,
            format_version,
            image_hash: key.image_hash,
            image_base: key.image_base,
            image_size: key.image_size,
            codegen_hash: key.codegen_hash,
            knobs: key.knobs,
        }
    }

    pub fn image_hash_hex(&self) -> String {
        format!("{:016x}{:016x}", self.image_hash[0], self.image_hash[1])
    }
}

/// Provenance of a native PC -> guest instruction mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PcMapSource {
    /// Resolved from a key-verified opt-in `.pcmap` sidecar matching image & codegen identity.
    PcmapSidecar,
    /// Backward-compatible path for existing `.aot` images without `.pcmap`: re-translated
    /// on demand and verified against the block's code shape & ARM64 words.
    AotRetranslateVerified,
    /// Backward-compatible runtime path where block shape matched and the sampled site held a
    /// live runtime patch (direct-link branch or LSE2 unaligned-trap branch).
    AotRetranslatePatched,
    /// Offline resolution of a pre-existing `.aot` image with an older `codegen_hash`, where
    /// re-translation matched the `.aot` block's stored ARM64 code words bit-for-bit.
    LegacyAotExactCodeMatch,
    /// Offline resolution where the `.aot` file's `codegen_hash` differed and re-translated
    /// code did not match stored words (reported honestly without guessing).
    CodegenMismatchUnmapped,
    /// No instruction span available (e.g. stubs/padding or block could not be re-translated).
    UnmappedBlockOnly,
}

impl PcMapSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PcmapSidecar => "pcmap_sidecar",
            Self::AotRetranslateVerified => "aot_retranslate_verified",
            Self::AotRetranslatePatched => "aot_retranslate_patched",
            Self::LegacyAotExactCodeMatch => "legacy_aot_exact_code_match",
            Self::CodegenMismatchUnmapped => "codegen_mismatch_unmapped",
            Self::UnmappedBlockOnly => "unmapped_block_only",
        }
    }
}

/// Actionable mapping from one sampled native PC offset `(module, block_rva, sub_off)` to
/// its exact AOT image identity, native span, guest instruction RVA, and decoded x86-64 form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPcSite {
    pub identity: AotModuleIdentity,
    pub block_rva: u64,
    pub section: NativeSpanSection,
    pub native_offset: u32,
    pub span_start: u32,
    pub span_end: u32,
    pub span_kind: Option<NativeSpanKind>,
    pub guest_rva: Option<u64>,
    pub guest_len: u16,
    pub op_index: Option<u16>,
    pub guest_count: u8,
    pub guest_form: String,
    pub guest_code: String,
    pub arm64_word: Option<u32>,
    pub source: PcMapSource,
}

impl ResolvedPcSite {
    /// Formatted native site label matching existing `pc-sample` conventions (`hot+0x30` / `cold+0x8`).
    pub fn site_tag(&self) -> String {
        format!("{}+0x{:x}", self.section.as_str(), self.native_offset)
    }

    /// Formatted native span range (`hot+0x2c..0x3c`).
    pub fn span_tag(&self) -> String {
        format!(
            "{}+0x{:x}..0x{:x}",
            self.section.as_str(),
            self.span_start,
            self.span_end
        )
    }
}

/// Split a `pc_sample` `sub_off` into `(section, byte_offset)` (high bit = cold).
#[inline]
pub fn decode_sub_off(sub_off: u32) -> (NativeSpanSection, u32) {
    if (sub_off & 0x8000_0000) != 0 {
        (NativeSpanSection::Cold, sub_off & 0x7FFF_FFFF)
    } else {
        (NativeSpanSection::Hot, sub_off)
    }
}

/// Encode `(section, byte_offset)` back to `pc_sample`'s `sub_off` convention.
#[inline]
pub fn encode_sub_off(section: NativeSpanSection, offset: u32) -> u32 {
    match section {
        NativeSpanSection::Hot => offset & 0x7FFF_FFFF,
        NativeSpanSection::Cold => 0x8000_0000 | (offset & 0x7FFF_FFFF),
    }
}

/// Parse a `hot+0x30` / `cold+0x14` site tag into `sub_off`.
pub fn parse_site_tag(raw: &str) -> Result<u32, String> {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix("hot+") {
        let off = parse_hex_or_dec_u32(rest)?;
        return Ok(encode_sub_off(NativeSpanSection::Hot, off));
    }
    if let Some(rest) = s.strip_prefix("cold+") {
        let off = parse_hex_or_dec_u32(rest)?;
        return Ok(encode_sub_off(NativeSpanSection::Cold, off));
    }
    Err(format!("invalid native site tag {raw:?} (expected hot+0xOFF or cold+0xOFF)"))
}

fn parse_hex_or_dec_u32(s: &str) -> Result<u32, String> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).map_err(|_| format!("invalid hex offset {s:?}"))
    } else {
        t.parse::<u32>().map_err(|_| format!("invalid offset {s:?}"))
    }
}

/// Compact per-block index entry inside a `.pcmap` sidecar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PcMapBlockEnt {
    pub block_rva: u32,
    pub main_bytes: u32,
    pub total_bytes: u32,
    pub guest_ops: u32,
    pub span_lo: u32,
    pub span_n: u32,
}

/// Compact per-span entry inside a `.pcmap` sidecar (20 bytes on disk).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PcMapSpanEnt {
    pub start_byte: u32,
    pub end_byte: u32,
    pub guest_rva: u32,
    pub guest_len: u16,
    pub op_index: u16,
    pub section: u8,
    pub kind: u8,
    pub guest_count: u8,
}

impl PcMapSpanEnt {
    fn from_native(s: NativeInsnSpan, image_base: u64) -> Self {
        let guest_rva = if s.guest_ip >= image_base {
            (s.guest_ip - image_base).min(u32::MAX as u64) as u32
        } else {
            u32::MAX
        };
        Self {
            start_byte: s.start_byte,
            end_byte: s.end_byte,
            guest_rva,
            guest_len: s.guest_len,
            op_index: s.op_index,
            section: s.section as u8,
            kind: s.kind as u8,
            guest_count: s.guest_count,
        }
    }

    fn to_native(self, image_base: u64) -> NativeInsnSpan {
        let section = match self.section {
            1 => NativeSpanSection::Cold,
            _ => NativeSpanSection::Hot,
        };
        let kind = match self.kind {
            0 => NativeSpanKind::Prologue,
            1 => NativeSpanKind::GuestOp,
            2 => NativeSpanKind::Epilogue,
            3 => NativeSpanKind::Terminator,
            4 => NativeSpanKind::ColdPath,
            _ => NativeSpanKind::LiteralPool,
        };
        let guest_ip = if self.guest_rva == u32::MAX {
            0
        } else {
            image_base.wrapping_add(self.guest_rva as u64)
        };
        NativeInsnSpan {
            section,
            kind,
            start_byte: self.start_byte,
            end_byte: self.end_byte,
            guest_ip,
            guest_len: self.guest_len,
            op_index: self.op_index,
            guest_count: self.guest_count,
        }
    }
}

/// Decoded opt-in `.pcmap` sidecar image bound to one exact [`AotKey`].
#[derive(Clone, Debug)]
pub(super) struct PcMapImage {
    pub name: String,
    pub key: AotKey,
    pub aot_format_version: u32,
    pub blocks: Vec<PcMapBlockEnt>,
    pub spans: Vec<PcMapSpanEnt>,
}

impl PcMapImage {
    pub(super) fn from_block_spans(
        name: &str,
        key: &AotKey,
        aot_format_version: u32,
        mut block_spans: Vec<(u64, u32, u32, u32, Vec<NativeInsnSpan>)>,
    ) -> Self {
        block_spans.sort_unstable_by_key(|(ip, _, _, _, _)| *ip);
        let mut blocks = Vec::with_capacity(block_spans.len());
        let total_spans: usize = block_spans.iter().map(|b| b.4.len()).sum();
        let mut spans = Vec::with_capacity(total_spans);
        let base = key.image_base;
        for (ip, main_bytes, total_bytes, guest_ops, sp) in block_spans {
            let block_rva = ip.wrapping_sub(base) as u32;
            let span_lo = spans.len() as u32;
            for s in sp {
                spans.push(PcMapSpanEnt::from_native(s, base));
            }
            let span_n = spans.len() as u32 - span_lo;
            blocks.push(PcMapBlockEnt {
                block_rva,
                main_bytes,
                total_bytes,
                guest_ops,
                span_lo,
                span_n,
            });
        }
        Self {
            name: name.to_string(),
            key: *key,
            aot_format_version,
            blocks,
            spans,
        }
    }

    pub(super) fn lookup_span(
        &self,
        block_rva: u64,
        section: NativeSpanSection,
        offset: u32,
    ) -> Option<NativeInsnSpan> {
        let rva32 = u32::try_from(block_rva).ok()?;
        let idx = self.blocks.binary_search_by_key(&rva32, |b| b.block_rva).ok()?;
        let b = &self.blocks[idx];
        let lo = b.span_lo as usize;
        let hi = lo.checked_add(b.span_n as usize)?;
        let sec = section as u8;
        for &s in self.spans.get(lo..hi)? {
            if s.section == sec && offset >= s.start_byte && offset < s.end_byte {
                return Some(s.to_native(self.key.image_base));
            }
        }
        None
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let cap = 128
            + self.name.len()
            + self.blocks.len() * 24
            + self.spans.len() * 20;
        let mut w = Vec::with_capacity(cap);
        let put32 = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        let put16 = |out: &mut Vec<u8>, v: u16| out.extend_from_slice(&v.to_le_bytes());
        let put64 = |out: &mut Vec<u8>, v: u64| out.extend_from_slice(&v.to_le_bytes());

        w.extend_from_slice(&PCMAP_MAGIC);
        put32(&mut w, PCMAP_VERSION);
        put32(&mut w, self.aot_format_version);
        for v in self.key.words() {
            put64(&mut w, v);
        }
        put32(&mut w, self.name.len() as u32);
        w.extend_from_slice(self.name.as_bytes());
        put32(&mut w, self.blocks.len() as u32);
        put32(&mut w, self.spans.len() as u32);
        for b in &self.blocks {
            put32(&mut w, b.block_rva);
            put32(&mut w, b.main_bytes);
            put32(&mut w, b.total_bytes);
            put32(&mut w, b.guest_ops);
            put32(&mut w, b.span_lo);
            put32(&mut w, b.span_n);
        }
        for s in &self.spans {
            put32(&mut w, s.start_byte);
            put32(&mut w, s.end_byte);
            put32(&mut w, s.guest_rva);
            put16(&mut w, s.guest_len);
            put16(&mut w, s.op_index);
            w.push(s.section);
            w.push(s.kind);
            w.push(s.guest_count);
            w.push(0);
        }
        let sum = H128::checksum64(&w);
        put64(&mut w, sum);
        w
    }

    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 80 {
            return None;
        }
        let body_len = bytes.len() - 8;
        let expected_sum = u64::from_le_bytes(bytes[body_len..].try_into().ok()?);
        if H128::checksum64(&bytes[..body_len]) != expected_sum {
            return None;
        }
        let mut p = 0usize;
        let take = |p: &mut usize, n: usize| -> Option<&[u8]> {
            let s = bytes.get(*p..p.checked_add(n)?)?;
            *p += n;
            Some(s)
        };
        let rd32 = |p: &mut usize| -> Option<u32> {
            let s = take(p, 4)?;
            Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        };
        let rd16 = |p: &mut usize| -> Option<u16> {
            let s = take(p, 2)?;
            Some(u16::from_le_bytes([s[0], s[1]]))
        };
        let rd64 = |p: &mut usize| -> Option<u64> {
            let s = take(p, 8)?;
            Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
        };
        if take(&mut p, 8)? != PCMAP_MAGIC {
            return None;
        }
        if rd32(&mut p)? != PCMAP_VERSION {
            return None;
        }
        let aot_format_version = rd32(&mut p)?;
        let mut k = [0u64; 6];
        for slot in &mut k {
            *slot = rd64(&mut p)?;
        }
        let key = AotKey {
            image_hash: [k[0], k[1]],
            image_base: k[2],
            image_size: k[3],
            codegen_hash: k[4],
            knobs: k[5],
        };
        let nlen = rd32(&mut p)? as usize;
        let name = std::str::from_utf8(take(&mut p, nlen)?).ok()?.to_string();
        let n_blocks = rd32(&mut p)? as usize;
        let n_spans = rd32(&mut p)? as usize;
        let need = p.checked_add(n_blocks.checked_mul(24)?)?.checked_add(n_spans.checked_mul(20)?)?;
        if need != body_len {
            return None;
        }
        let mut blocks = Vec::with_capacity(n_blocks);
        for _ in 0..n_blocks {
            let b = PcMapBlockEnt {
                block_rva: rd32(&mut p)?,
                main_bytes: rd32(&mut p)?,
                total_bytes: rd32(&mut p)?,
                guest_ops: rd32(&mut p)?,
                span_lo: rd32(&mut p)?,
                span_n: rd32(&mut p)?,
            };
            if (b.span_lo as usize).checked_add(b.span_n as usize)? > n_spans {
                return None;
            }
            if blocks.last().is_some_and(|prev: &PcMapBlockEnt| prev.block_rva >= b.block_rva) {
                return None;
            }
            blocks.push(b);
        }
        let mut spans = Vec::with_capacity(n_spans);
        for _ in 0..n_spans {
            let start_byte = rd32(&mut p)?;
            let end_byte = rd32(&mut p)?;
            let guest_rva = rd32(&mut p)?;
            let guest_len = rd16(&mut p)?;
            let op_index = rd16(&mut p)?;
            let tail = take(&mut p, 4)?;
            if end_byte < start_byte {
                return None;
            }
            spans.push(PcMapSpanEnt {
                start_byte,
                end_byte,
                guest_rva,
                guest_len,
                op_index,
                section: tail[0],
                kind: tail[1],
                guest_count: tail[2],
            });
        }
        Some(Self { name, key, aot_format_version, blocks, spans })
    }
}

/// Separate CPU sidecar path (`<PORT_AOT_DIR>/pcmap/<name>-<key.id():016x>.pcmap`).
pub(super) fn pcmap_file_in(root: &Path, name: &str, key: &AotKey) -> PathBuf {
    root.join("pcmap").join(format!("{name}-{:016x}.pcmap", key.id()))
}

/// Write an opt-in `.pcmap` sidecar atomically into `<PORT_AOT_DIR>/pcmap/`.
pub(super) fn write_pcmap_sidecar(
    root: &Path,
    name: &str,
    key: &AotKey,
    block_spans: Vec<(u64, u32, u32, u32, Vec<NativeInsnSpan>)>,
) -> std::io::Result<PathBuf> {
    let img = PcMapImage::from_block_spans(name, key, FORMAT_VERSION, block_spans);
    let path = pcmap_file_in(root, name, key);
    write_atomic(&path, &img.encode())?;
    Ok(path)
}

/// Load and strictly validate an opt-in `.pcmap` sidecar matching `(name, key)`.
pub(super) fn read_pcmap_file_in(
    primary_dir: &Path,
    fallback_dirs: &[PathBuf],
    name: &str,
    key: &AotKey,
) -> Option<PcMapImage> {
    for dir in core::iter::once(primary_dir).chain(fallback_dirs.iter().map(PathBuf::as_path)) {
        let p = pcmap_file_in(dir, name, key);
        if let Ok(bytes) = std::fs::read(&p) {
            if let Some(map) = PcMapImage::decode(&bytes) {
                if map.name == name && map.key == *key {
                    return Some(map);
                }
            }
        }
    }
    None
}

pub(super) fn read_pcmap_file(name: &str, key: &AotKey) -> Option<PcMapImage> {
    if super::disk_aot_disabled() {
        return None;
    }
    let primary = cache_dir();
    let fallbacks = fallback_cache_dirs_for(&primary);
    read_pcmap_file_in(&primary, &fallbacks, name, key)
}

/// Locate a `.pcmap` sidecar next to an explicit `.aot` file path (checking `<dir>/pcmap/<stem>.pcmap`
/// and `<dir>/<stem>.pcmap`), verifying strict identity match against `(name, key)`.
fn read_pcmap_beside_aot(aot_path: &Path, name: &str, key: &AotKey) -> Option<PcMapImage> {
    let dir = aot_path.parent()?;
    let stem = aot_path.file_stem()?.to_str()?;
    let cands = [
        dir.join("pcmap").join(format!("{stem}.pcmap")),
        dir.join(format!("{stem}.pcmap")),
        pcmap_file_in(dir, name, key),
    ];
    for p in &cands {
        if let Ok(bytes) = std::fs::read(p) {
            if let Some(map) = PcMapImage::decode(&bytes) {
                if map.name == name && map.key == *key {
                    return Some(map);
                }
            }
        }
    }
    None
}

/// Find the exact [`NativeInsnSpan`] covering `(section, offset)`.
pub fn find_span(
    spans: &[NativeInsnSpan],
    section: NativeSpanSection,
    offset: u32,
) -> Option<NativeInsnSpan> {
    spans
        .iter()
        .copied()
        .find(|s| s.section == section && offset >= s.start_byte && offset < s.end_byte)
}

/// Decode `guest_count` (minimum 1) x86-64 instructions starting at `guest_ip` from `guest_bytes`
/// into `(intel_form, iced_code_names)`.
pub fn decode_guest_form(guest_bytes: &[u8], guest_ip: u64, guest_count: u8) -> (String, String) {
    if guest_bytes.is_empty() {
        return (String::new(), String::new());
    }
    let want = (guest_count as usize).max(1);
    let mut dec = Decoder::with_ip(64, guest_bytes, guest_ip, DecoderOptions::NONE);
    let mut fmt = IntelFormatter::new();
    let mut forms = Vec::with_capacity(want);
    let mut codes = Vec::with_capacity(want);
    for _ in 0..want {
        if !dec.can_decode() {
            break;
        }
        let ins = dec.decode();
        if ins.is_invalid() {
            break;
        }
        let mut s = String::new();
        fmt.format(&ins, &mut s);
        forms.push(s);
        codes.push(format!("{:?}", ins.code()));
    }
    (forms.join("; "), codes.join("+"))
}

/// Safely decode guest instruction form from a live mapped PE image `[base, base + size)`,
/// formatting branch/RIP-relative targets against the logical `image_base`.
pub(super) fn decode_live_guest_form(
    base: usize,
    size: usize,
    image_base: u64,
    guest_rva: u64,
    guest_len: u16,
    guest_count: u8,
) -> (String, String) {
    let Ok(rva) = usize::try_from(guest_rva) else {
        return (String::new(), String::new());
    };
    if rva >= size {
        return (String::new(), String::new());
    }
    let avail = (size - rva).min(usize::from(guest_len).max(15).min(64));
    let slice = unsafe { core::slice::from_raw_parts((base + rva) as *const u8, avail) };
    let ip = if image_base != 0 {
        image_base.wrapping_add(guest_rva)
    } else {
        (base as u64).wrapping_add(guest_rva)
    };
    decode_guest_form(slice, ip, guest_count)
}

#[derive(Clone)]
struct CachedBlockSpans {
    spans: Vec<NativeInsnSpan>,
    /// Rebased hot+cold words from re-translation (for exact vs patched verification).
    hot_words: Vec<u32>,
    cold_words: Vec<u32>,
    reloc_words: HashSet<(NativeSpanSection, u32)>,
}

struct LiveBlockSpanCache {
    bc: Box<BlockCache>,
    scratch: Vec<u32>,
    tr_scratch: jit::TrScratch,
    /// `(key_id, block_rva)` -> cached spans (None if re-translation failed or mismatched shape).
    entries: HashMap<(u64, u64), Option<CachedBlockSpans>>,
}

// SAFETY: `LiveBlockSpanCache` is only accessed while holding its `Mutex`.
unsafe impl Send for LiveBlockSpanCache {}

fn live_span_cache() -> &'static Mutex<LiveBlockSpanCache> {
    static C: OnceLock<Mutex<LiveBlockSpanCache>> = OnceLock::new();
    C.get_or_init(|| {
        Mutex::new(LiveBlockSpanCache {
            bc: Box::new(BlockCache::new()),
            scratch: Vec::new(),
            tr_scratch: jit::TrScratch::new(),
            entries: HashMap::new(),
        })
    })
}

/// Clear the process-global on-demand block span cache (for deterministic tests).
#[cfg(test)]
pub(super) fn clear_live_span_cache() {
    if let Ok(mut g) = live_span_cache().lock() {
        g.entries.clear();
    }
}

fn reloc_word_set(relocs: &[jit::AotReloc], main: u32) -> HashSet<(NativeSpanSection, u32)> {
    let mut set = HashSet::with_capacity(relocs.len() * 2);
    for r in relocs {
        for w in [r.word, r.word + 1] {
            if w < main {
                set.insert((NativeSpanSection::Hot, w * 4));
            } else {
                set.insert((NativeSpanSection::Cold, (w - main) * 4));
            }
        }
    }
    set
}

/// Backward-compatible runtime block span reconstruction for an existing live `.aot` image
/// without a `.pcmap` sidecar. Translates only the queried block on demand and checks shape
/// + ARM64 word agreement against the live `MAP_JIT` instruction.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_live_block_site(
    identity: &AotModuleIdentity,
    base: usize,
    size: usize,
    img: &Image,
    block: &BlockEnt,
    live_word: Option<u32>,
    pcmap: Option<&PcMapImage>,
    sub_off: u32,
) -> ResolvedPcSite {
    let (section, offset) = decode_sub_off(sub_off);
    let block_rva = block.ip.wrapping_sub(base as u64);

    // 1. Fast path: opt-in `.pcmap` sidecar attached to this live module.
    if let Some(map) = pcmap {
        if let Some(sp) = map.lookup_span(block_rva, section, offset) {
            return build_resolved_site(
                identity,
                base,
                size,
                block_rva,
                section,
                offset,
                sp,
                live_word,
                PcMapSource::PcmapSidecar,
            );
        }
    }

    // 2. Backward-compatible on-demand single-block reconstruction (cached per `(key_id, block_rva)`).
    let cached = {
        let mut cache = live_span_cache().lock().unwrap_or_else(|e| e.into_inner());
        let cache_key = (identity.key_id, block_rva);
        if !cache.entries.contains_key(&cache_key) {
            let built = unsafe {
                let LiveBlockSpanCache { ref mut bc, ref mut scratch, ref mut tr_scratch, .. } =
                    *cache;
                tr_scratch.aot_text = super::format::region_text(base, size);
                tr_scratch.aot_ram = super::format::region_ram(base, size);
                let bcp: *mut BlockCache = &mut **bc;
                let ho = block.code_off;
                let co = block.cold_off;
                let bank_off = img.bank_of_off(ho);
                let ho_rel = (ho - bank_off) as usize;
                let co_rel = (co - bank_off) as usize;
                jit::aot_translate_with_spans(
                    bcp,
                    block.ip,
                    BUILD_VBASE + ho_rel,
                    BUILD_VBASE,
                    &img.stubs,
                    scratch,
                    tr_scratch,
                )
                .and_then(|(mut t, spans)| {
                    if t.main != block.main
                        || t.words.len() != block.words as usize
                        || t.guest != block.guest
                    {
                        return None;
                    }
                    split_and_rebase_block(&mut t, ho_rel, 0, ho_rel, co_rel, 0, &img.stubs);
                    let main_u = t.main as usize;
                    let relocs = reloc_word_set(&t.relocs, t.main);
                    let hot_words = t.words[..main_u].to_vec();
                    let cold_words = t.words[main_u..].to_vec();
                    Some(CachedBlockSpans {
                        spans,
                        hot_words,
                        cold_words,
                        reloc_words: relocs,
                    })
                })
            };
            if cache.entries.len() >= 8192 {
                cache.entries.clear();
            }
            cache.entries.insert(cache_key, built);
        }
        cache.entries.get(&cache_key).cloned().flatten()
    };

    if let Some(entry) = cached {
        if let Some(sp) = find_span(&entry.spans, section, offset) {
            let expected_word = match section {
                NativeSpanSection::Hot => entry.hot_words.get((offset / 4) as usize).copied(),
                NativeSpanSection::Cold => entry.cold_words.get((offset / 4) as usize).copied(),
            };
            let source = match (live_word, expected_word) {
                (Some(lw), Some(ew)) if lw == ew || entry.reloc_words.contains(&(section, offset)) => {
                    PcMapSource::AotRetranslateVerified
                }
                (Some(_), Some(_)) => PcMapSource::AotRetranslatePatched,
                _ => PcMapSource::AotRetranslateVerified,
            };
            return build_resolved_site(
                identity,
                base,
                size,
                block_rva,
                section,
                offset,
                sp,
                live_word.or(expected_word),
                source,
            );
        }
    }

    // 3. Honest fallback: report block RVA + raw word without fabricating a guest instruction.
    ResolvedPcSite {
        identity: identity.clone(),
        block_rva,
        section,
        native_offset: offset,
        span_start: offset,
        span_end: offset.saturating_add(4),
        span_kind: None,
        guest_rva: None,
        guest_len: 0,
        op_index: None,
        guest_count: 0,
        guest_form: String::new(),
        guest_code: String::new(),
        arm64_word: live_word,
        source: PcMapSource::UnmappedBlockOnly,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_resolved_site(
    identity: &AotModuleIdentity,
    base: usize,
    size: usize,
    block_rva: u64,
    section: NativeSpanSection,
    offset: u32,
    sp: NativeInsnSpan,
    arm64_word: Option<u32>,
    source: PcMapSource,
) -> ResolvedPcSite {
    let guest_rva = (sp.guest_ip != 0 && sp.guest_ip >= identity.image_base)
        .then(|| sp.guest_ip.wrapping_sub(identity.image_base));
    let (guest_form, guest_code) = match guest_rva {
        Some(grva) if sp.kind != NativeSpanKind::LiteralPool => decode_live_guest_form(
            base,
            size,
            identity.image_base,
            grva,
            sp.guest_len,
            sp.guest_count,
        ),
        _ => (String::new(), String::new()),
    };
    ResolvedPcSite {
        identity: identity.clone(),
        block_rva,
        section,
        native_offset: offset,
        span_start: sp.start_byte,
        span_end: sp.end_byte,
        span_kind: Some(sp.kind),
        guest_rva,
        guest_len: sp.guest_len,
        op_index: (sp.op_index != u16::MAX).then_some(sp.op_index),
        guest_count: sp.guest_count,
        guest_form,
        guest_code,
        arm64_word,
        source,
    }
}

/// Offline guard temporarily wiring `crate::exe::{base, preferred_base, image_size}`,
/// hardware-trap codegen knobs (`LSE2_TRAP_READY`, `HW_RANGE_READY` matching `key.knobs`),
/// PE read-only section ranges, and PE `VolatileMetadata` so offline re-translation of an
/// existing `.aot` file reproduces the exact ARM64 codegen emitted by `port-runner`.
struct OfflineExeBaseGuard {
    prev_base: usize,
    prev_pref: u64,
    prev_size: u64,
    prev_lse2_ready: bool,
    prev_hw_range_ready: bool,
    logical_base: u64,
    mapped_size: usize,
}

impl OfflineExeBaseGuard {
    fn enter(mapped_base: usize, mapped_size: usize, key: &AotKey) -> Self {
        let prev_base = crate::exe::base();
        let prev_pref = crate::exe::preferred_base();
        let prev_size = crate::exe::image_size();
        let lse2_on = ((key.knobs >> 33) & 1) != 0;
        let hw_range_on = ((key.knobs >> 35) & 1) != 0;
        let prev_lse2_ready = jit::swap_lse2_trap_ready(lse2_on);
        let prev_hw_range_ready = jit::swap_hw_range_ready(hw_range_on);
        crate::exe::set_base(mapped_base);
        crate::exe::set_preferred_base(key.image_base, key.image_size);
        unsafe {
            crate::dll_native::register_offline_ro_sections(
                mapped_base,
                mapped_size,
                key.image_base as usize,
            );
            super::volatile::register_offline_module(mapped_base, mapped_size, key.image_base);
        }
        Self {
            prev_base,
            prev_pref,
            prev_size,
            prev_lse2_ready,
            prev_hw_range_ready,
            logical_base: key.image_base,
            mapped_size,
        }
    }
}

impl Drop for OfflineExeBaseGuard {
    fn drop(&mut self) {
        crate::dll_native::unregister_offline_ro_sections(
            self.logical_base as usize,
            self.mapped_size,
        );
        super::volatile::unregister_offline_module(self.logical_base, self.mapped_size as u64);
        jit::swap_lse2_trap_ready(self.prev_lse2_ready);
        jit::swap_hw_range_ready(self.prev_hw_range_ready);
        crate::exe::set_base(self.prev_base);
        crate::exe::set_preferred_base(self.prev_pref, self.prev_size);
    }
}

fn block_words_match_exact(
    re_hot: &[u32],
    re_cold: &[u32],
    file_hot: &[u32],
    file_cold: &[u32],
    relocs: &[jit::AotReloc],
    main: u32,
) -> bool {
    if re_hot.len() != file_hot.len() || re_cold.len() != file_cold.len() {
        return false;
    }
    let skip = reloc_word_set(relocs, main);
    for (i, (&x, &y)) in re_hot.iter().zip(file_hot).enumerate() {
        if x != y && !skip.contains(&(NativeSpanSection::Hot, (i * 4) as u32)) {
            return false;
        }
    }
    for (i, (&x, &y)) in re_cold.iter().zip(file_cold).enumerate() {
        if x != y && !skip.contains(&(NativeSpanSection::Cold, (i * 4) as u32)) {
            return false;
        }
    }
    true
}

/// Inspect an existing `.aot` file on disk (format v5–v9, with or without `.pcmap` sidecar,
/// and including pre-existing `.aot` files from earlier codegen hashes) and resolve each
/// `(block_rva, sub_off)` query to its exact AOT identity, native PC span, guest RVA, and
/// decoded x86-64 form.
///
/// When `pe_path` is provided, guest instruction bytes are read from the PE image and
/// backward-compatible block re-translation is verified word-for-word against the `.aot`
/// block's stored ARM64 code words.
pub fn inspect_aot_file_sites(
    aot_path: &Path,
    pe_path: Option<&Path>,
    queries: &[(u64, u32)],
) -> Result<(AotModuleIdentity, Vec<ResolvedPcSite>), String> {
    let raw = std::fs::read(aot_path)
        .map_err(|e| format!("read {}: {e}", aot_path.display()))?;
    let (name, key, img, _flags, format_version) = decode_with_version(&raw)
        .ok_or_else(|| format!("{}: invalid or corrupt .aot cache file", aot_path.display()))?;
    let identity = AotModuleIdentity::from_key(&name, &key, format_version);
    let sidecar = read_pcmap_beside_aot(aot_path, &name, &key);

    let mapped_pe = match pe_path {
        Some(p) => Some(crate::emu::verify::MappedPe::load(p)?),
        None => None,
    };

    let same_codegen = key.codegen_hash == codegen_hash();
    let _exe_guard = mapped_pe
        .as_ref()
        .map(|pe| OfflineExeBaseGuard::enter(pe.base, pe.size, &key));
    let mut bc = Box::new(BlockCache::new());
    let bcp: *mut BlockCache = &mut *bc;
    let mut scratch = Vec::new();
    let mut tr_scratch = jit::TrScratch::new();
    if let Some(pe) = &mapped_pe {
        tr_scratch.aot_text = unsafe { super::format::region_text(pe.base, pe.size) };
        // Text eligibility checks read from this temporary mapping. The RAM
        // guard instead emits an immediate compared with a guest pointer, so
        // reproduce its original address after checking the new PE headers.
        tr_scratch.aot_ram =
            unsafe { super::format::region_ram(pe.base, pe.size) }.and_then(|(lo, hi)| {
                let base = usize::try_from(key.image_base).ok()?;
                Some((
                    base.checked_add(lo - pe.base)?,
                    base.checked_add(hi - pe.base)?,
                ))
            });
    }
    let mut re_cache: HashMap<u64, Option<(Vec<NativeInsnSpan>, bool)>> = HashMap::new();

    let mut out = Vec::with_capacity(queries.len());
    for &(block_rva, sub_off) in queries {
        let (section, offset) = decode_sub_off(sub_off);
        let block_ip = key.image_base.wrapping_add(block_rva);
        let block_opt = if img.blocks_sorted {
            img.blocks
                .binary_search_by_key(&block_ip, |b| b.ip)
                .ok()
                .map(|i| &img.blocks[i])
        } else {
            img.blocks.iter().find(|b| b.ip == block_ip)
        };
        let arm64_word = block_opt.and_then(|b| {
            let words = match section {
                NativeSpanSection::Hot => img.hot_words_of(b),
                NativeSpanSection::Cold => img.cold_words_of(b),
            };
            words.get((offset / 4) as usize).copied()
        });

        // 1. Prefer verified matching `.pcmap` sidecar.
        if let Some(ref map) = sidecar {
            if let Some(sp) = map.lookup_span(block_rva, section, offset) {
                let (base, size) = mapped_pe.as_ref().map_or((0, 0), |pe| (pe.base, pe.size));
                out.push(build_resolved_site(
                    &identity,
                    base,
                    size,
                    block_rva,
                    section,
                    offset,
                    sp,
                    arm64_word,
                    PcMapSource::PcmapSidecar,
                ));
                continue;
            }
        }

        // 2. Backward-compatible word-verified re-translation when PE bytes are available.
        if let (Some(pe), Some(b)) = (mapped_pe.as_ref(), block_opt) {
            let entry = re_cache.entry(block_rva).or_insert_with(|| unsafe {
                let ho = b.code_off;
                let co = b.cold_off;
                let bank_off = img.bank_of_off(ho);
                let ho_rel = (ho - bank_off) as usize;
                let co_rel = (co - bank_off) as usize;
                let (mut t, spans) = jit::aot_translate_with_spans(
                    bcp,
                    b.ip,
                    BUILD_VBASE + ho_rel,
                    BUILD_VBASE,
                    &img.stubs,
                    &mut scratch,
                    &mut tr_scratch,
                )?;
                if t.main != b.main || t.words.len() != b.words as usize || t.guest != b.guest {
                    log::debug!(
                        "pc_map offline: block {block_rva:#x} shape mismatch re=(main={},words={},guest={}) file=(main={},words={},guest={})",
                        t.main,
                        t.words.len(),
                        t.guest,
                        b.main,
                        b.words,
                        b.guest,
                    );
                    return None;
                }
                split_and_rebase_block(&mut t, ho_rel, 0, ho_rel, co_rel, 0, &img.stubs);
                let main_u = t.main as usize;
                let exact = block_words_match_exact(
                    &t.words[..main_u],
                    &t.words[main_u..],
                    img.hot_words_of(b),
                    img.cold_words_of(b),
                    &t.relocs,
                    t.main,
                );
                Some((spans, exact))
            });
            if let Some((spans, exact)) = entry {
                if *exact {
                    if let Some(sp) = find_span(spans, section, offset) {
                        let source = if same_codegen {
                            PcMapSource::AotRetranslateVerified
                        } else {
                            PcMapSource::LegacyAotExactCodeMatch
                        };
                        out.push(build_resolved_site(
                            &identity,
                            pe.base,
                            pe.size,
                            block_rva,
                            section,
                            offset,
                            sp,
                            arm64_word,
                            source,
                        ));
                        continue;
                    }
                }
            }
        }

        let source = if !same_codegen && block_opt.is_some() {
            PcMapSource::CodegenMismatchUnmapped
        } else {
            PcMapSource::UnmappedBlockOnly
        };
        out.push(ResolvedPcSite {
            identity: identity.clone(),
            block_rva,
            section,
            native_offset: offset,
            span_start: offset,
            span_end: offset.saturating_add(4),
            span_kind: None,
            guest_rva: None,
            guest_len: 0,
            op_index: None,
            guest_count: 0,
            guest_form: String::new(),
            guest_code: String::new(),
            arm64_word,
            source,
        });
    }

    Ok((identity, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emu::aot::format::{encode, module_key};
    use crate::emu::aot::runtime::{install_image, set_module_identity, test_uninstall, Verify};
    use crate::emu::jit::AOT_STUBS_BYTES;

    /// Build a minimal valid synthetic PE32+ AMD64 image containing `code` at RVA `0x1000`.
    fn build_synthetic_pe(code: &[u8]) -> Vec<u8> {
        let mut pe = vec![0u8; 0x2000];
        // DOS header
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        // PE\0\0 + COFF
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes()); // AMD64
        pe[0x86..0x88].copy_from_slice(&1u16.to_le_bytes()); // 1 section
        pe[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes()); // SizeOfOptionalHeader
        // Optional header PE32+
        let opt = 0x98;
        pe[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes());
        pe[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes()); // EntryPoint
        pe[opt + 24..opt + 32].copy_from_slice(&0x0000_0001_4000_0000u64.to_le_bytes()); // ImageBase
        pe[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes()); // SizeOfImage
        pe[opt + 60..opt + 64].copy_from_slice(&0x0200u32.to_le_bytes()); // SizeOfHeaders
        // Section header `.text` at opt + 0xF0 = 0x188
        let sec = opt + 0xF0;
        pe[sec..sec + 5].copy_from_slice(b".text");
        pe[sec + 8..sec + 12].copy_from_slice(&(code.len() as u32).to_le_bytes()); // VirtualSize
        pe[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // VirtualAddress
        pe[sec + 16..sec + 20].copy_from_slice(&0x1000u32.to_le_bytes()); // SizeOfRawData
        pe[sec + 20..sec + 24].copy_from_slice(&0x1000u32.to_le_bytes()); // PointerToRawData
        pe[sec + 36..sec + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes()); // CNT_CODE | MEM_EXECUTE | MEM_READ
        pe[0x1000..0x1000 + code.len()].copy_from_slice(code);
        pe
    }

    /// Multi-instruction x86-64 guest block (compare-and-exchange retry pattern + ALU + branch):
    ///   +0x00: 8b 01        mov eax, [rcx]
    ///   +0x02: 8d 50 01     lea edx, [rax+1]
    ///   +0x05: f0 0f b1 11  lock cmpxchg [rcx], edx
    ///   +0x09: 75 f5        jne -11 (back to +0x00)
    const MULTI_INSN_BLOCK: &[u8] = &[
        0x8B, 0x01, // mov eax, [rcx]
        0x8D, 0x50, 0x01, // lea edx, [rax+1]
        0xF0, 0x0F, 0xB1, 0x11, // lock cmpxchg [rcx], edx
        0x75, 0xF5, // jne +0x00
    ];

    /// Same code, stubs, decoder cache and allocator. Alternate the order to expose
    /// the isolated cost of zeroing an entire emission buffer before a small block.
    #[test]
    #[ignore = "release-mode AOT throughput diagnostic"]
    fn bench_aot_worker_scratch() {
        let pe = crate::emu::verify::MappedPe::from_bytes(
            "scratch.dll", &build_synthetic_pe(MULTI_INSN_BLOCK),
        ).unwrap();
        let ip = (pe.base + 0x1000) as u64;
        let mut stubs = vec![0; AOT_STUBS_BYTES / 4];
        let offs = unsafe { jit::aot_emit_stubs(stubs.as_mut_ptr(), BUILD_VBASE) }.unwrap();
        let mut bc = Box::new(BlockCache::new());
        let mut sc = Vec::new();
        let mut tr = jit::TrScratch::new();
        let mut run = |reset: bool, n: usize| {
            let start = std::time::Instant::now();
            let mut words = 0;
            for _ in 0..n {
                if reset {
                    sc.clear();
                }
                let b = unsafe {
                    jit::aot_translate(&mut *bc, ip, BUILD_VBASE + 0x1000,
                        BUILD_VBASE, &offs, &mut sc, &mut tr)
                }.unwrap();
                words += std::hint::black_box(b).words.len();
            }
            (start.elapsed().as_nanos() as f64 / n as f64, words)
        };
        run(false, 128);
        for reset_first in [true, false, true, false, true, false] {
            let a = run(reset_first, 20_000);
            let b = run(!reset_first, 20_000);
            assert_eq!(a.1, b.1);
            let (old, new) = if reset_first { (a, b) } else { (b, a) };
            eprintln!("scratch  ns/block  clear={:.1}  reuse={:.1}  words={}", old.0, new.0, new.1 / 20_000);
        }
    }

    #[test]
    fn multi_instruction_block_spans_preserve_exact_codegen_and_cover_every_word() {
        let pe = crate::emu::verify::MappedPe::from_bytes(
            "multi_block_test.dll",
            &build_synthetic_pe(MULTI_INSN_BLOCK),
        )
        .expect("map synthetic PE");
        let ip = (pe.base + 0x1000) as u64;
        let mut stub_buf = vec![0u32; AOT_STUBS_BYTES / 4];
        let offs = unsafe { jit::aot_emit_stubs(stub_buf.as_mut_ptr(), BUILD_VBASE) }.expect("stubs");
        let mut bc = Box::new(BlockCache::new());
        let bcp: *mut BlockCache = &mut *bc;
        let mut sc1 = Vec::new();
        // The second translation reuses a buffer containing arbitrary earlier output.
        // Poison both the used prefix and the tail to catch stale padding and fixups.
        let mut sc2 = vec![0xBAD0_F00D; jit::AOT_MAX_BLOCK_BYTES / 4];
        let mut tr1 = jit::TrScratch::new();
        let mut tr2 = jit::TrScratch::new();

        let plain = unsafe {
            jit::aot_translate(bcp, ip, BUILD_VBASE + 0x1000, BUILD_VBASE, &offs, &mut sc1, &mut tr1)
        }
        .expect("plain aot_translate");
        let (with_map, spans) = unsafe {
            jit::aot_translate_with_spans(
                bcp,
                ip,
                BUILD_VBASE + 0x1000,
                BUILD_VBASE,
                &offs,
                &mut sc2,
                &mut tr2,
            )
        }
        .expect("aot_translate_with_spans");

        // Zero codegen drift: recording spans MUST produce bit-for-bit identical machine code.
        assert_eq!(sc2[with_map.words.len()], 0xBAD0_F00D);
        assert_eq!(plain.words, with_map.words);
        assert_eq!(plain.main, with_map.main);
        assert_eq!(plain.cold_code_end, with_map.cold_code_end);
        assert_eq!(plain.guest, with_map.guest);
        assert_eq!(plain.links, with_map.links);
        assert_eq!(plain.relocs, with_map.relocs);
        assert_eq!(plain.assume, with_map.assume);
        assert_eq!(with_map.guest, 4);

        // Every hot 4-byte word in `[0, main * 4)` must be covered by a contiguous span.
        let main_bytes = with_map.main * 4;
        for off in (0..main_bytes).step_by(4) {
            assert!(
                find_span(&spans, NativeSpanSection::Hot, off).is_some(),
                "hot+0x{off:x} uncovered in spans: {spans:?}"
            );
        }

        // Verify all 4 guest instructions (`mov`, `lea`, `lock cmpxchg`, `jne`) appear at exact RVAs.
        let expected_rvas = [0x1000u64, 0x1002u64, 0x1005u64, 0x1009u64];
        let mut seen_rvas = Vec::new();
        let mut saw_casal = false;
        for sp in spans.iter().filter(|s| {
            s.section == NativeSpanSection::Hot
                && matches!(s.kind, NativeSpanKind::GuestOp | NativeSpanKind::Terminator)
        }) {
            let grva = sp.guest_ip - pe.base as u64;
            seen_rvas.push(grva);
            let (form, code) = decode_live_guest_form(
                pe.base,
                pe.size,
                pe.base as u64,
                grva,
                sp.guest_len,
                sp.guest_count,
            );
            if grva == 0x1005 {
                assert!(
                    form.contains("cmpxchg"),
                    "expected cmpxchg at guest RVA 0x1005, got {form:?} ({code:?})"
                );
                // Confirm the emitted ARM64 `casal` word lies strictly inside the 0x1005 span!
                for off in (sp.start_byte..sp.end_byte).step_by(4) {
                    let w = with_map.words[(off / 4) as usize];
                    // ARM64 32-bit `casal`: bits [31:24]=0x88, [23:21]=0b111, [15]=1 (acquire+release)
                    if (w & 0xFFE0_FC00) == 0x88E0_FC00 {
                        saw_casal = true;
                    }
                }
            }
        }
        assert_eq!(seen_rvas, expected_rvas, "guest instruction RVAs must match block order");
        assert!(saw_casal, "emitted ARM64 casal instruction must fall inside lock cmpxchg span");
    }

    #[test]
    fn cold_branches_resolve_to_the_guest_instruction_that_emitted_them() {
        jit::test_set_knobs(jit::TestKnobs { fast_nan: Some(false), ..jit::TestKnobs::NONE });
        // Each instruction has a partner of the same kind with its own fallback.
        let pairs: &[(&str, &[u8], &[u8])] = &[
            ("timestamp", &[0x0F, 0x31], &[0x0F, 0x01, 0xF9]), // rdtsc, rdtscp
            ("NaN", &[0xF3, 0x0F, 0x58, 0xC1], &[0xF3, 0x0F, 0x59, 0xD3]), // addss, mulss
            ("x87", &[0xD9, 0xE8], &[0xD9, 0xEE]),             // fld1, fldz
            ("system", &[0x0F, 0xAE, 0x10], &[0x0F, 0xAE, 0x11]), // ldmxcsr [rax], [rcx]
            (
                "atomic",
                &[0xF0, 0x0F, 0xB1, 0x11],
                &[0xF0, 0x0F, 0xC1, 0x0A],
            ), // lock cmpxchg, xadd
        ];
        let mut stub_buf = vec![0u32; AOT_STUBS_BYTES / 4];
        let offs = unsafe { jit::aot_emit_stubs(stub_buf.as_mut_ptr(), BUILD_VBASE) }.unwrap();
        for &(name, first, second) in pairs {
            let code = [first, second, &[0xc3]].concat();
            let pe =
                crate::emu::verify::MappedPe::from_bytes(name, &build_synthetic_pe(&code)).unwrap();
            let ip = (pe.base + 0x1000) as u64;
            let mut cache = Box::new(BlockCache::new());
            let mut scratch = Vec::new();
            let mut tr = jit::TrScratch::new();
            let (block, spans) = unsafe {
                jit::aot_translate_with_spans(
                    &mut *cache,
                    ip,
                    BUILD_VBASE + 0x1000,
                    BUILD_VBASE,
                    &offs,
                    &mut scratch,
                    &mut tr,
                )
            }
            .unwrap();
            let plain = unsafe {
                jit::aot_translate(
                    &mut *cache,
                    ip,
                    BUILD_VBASE + 0x1000,
                    BUILD_VBASE,
                    &offs,
                    &mut scratch,
                    &mut tr,
                )
            }
            .unwrap();
            assert_eq!(block.words, plain.words, "{name}");
            for (op, offset, len) in [(0, 0, first.len()), (1, first.len(), second.len())] {
                let hot = spans
                    .iter()
                    .find(|s| {
                        s.section == NativeSpanSection::Hot
                            && s.kind == NativeSpanKind::GuestOp
                            && s.op_index == op
                    })
                    .unwrap();
                let mut targets = 0;
                for at in hot.start_byte / 4..hot.end_byte / 4 {
                    let word = block.words[at as usize];
                    // Sign-extend the word displacement of B, B.cond, CBZ/CBNZ or TBZ/TBNZ.
                    let delta = if word >> 26 == 0b000101 {
                        ((word << 6) as i32) >> 6
                    } else if word & 0xff00_0010 == 0x5400_0000 || word & 0x7e00_0000 == 0x3400_0000 {
                        ((word << 8) as i32) >> 13
                    } else if word & 0x7e00_0000 == 0x3600_0000 {
                        ((word << 13) as i32) >> 18
                    } else {
                        continue;
                    };
                    let target = i64::from(at) + i64::from(delta);
                    if !(i64::from(block.main)..i64::from(block.cold_code_end)).contains(&target) {
                        continue;
                    }
                    let cold_offset = (target as u32 - block.main) * 4;
                    let cold = find_span(&spans, NativeSpanSection::Cold, cold_offset).unwrap();
                    assert_eq!(
                        cold.start_byte, cold_offset,
                        "{name} op {op}: branch into another stub"
                    );
                    assert_eq!(
                        (
                            cold.guest_ip,
                            cold.op_index,
                            cold.guest_len,
                            cold.guest_count
                        ),
                        (ip + offset as u64, op, len as u16, 1),
                        "{name} op {op}"
                    );
                    targets += 1;
                }
                assert!(targets > 0, "{name} op {op}: missing branch to cold code");
            }
            if name == "x87" {
                assert!(
                    spans.iter().any(|s| s.section == NativeSpanSection::Cold
                        && s.kind == NativeSpanKind::ColdPath
                        && s.op_index == u16::MAX
                        && s.guest_count == 0),
                    "shared x87 trampoline needs its own span"
                );
            }
        }
        jit::test_set_knobs(jit::TestKnobs::NONE);
    }

    #[test]
    fn offline_locked_run_reuses_the_compiled_guest_data_address() {
        struct Reset(jit::TestKnobs);
        impl Drop for Reset {
            fn drop(&mut self) {
                jit::test_set_knobs(self.0);
            }
        }
        let _reset = Reset(jit::test_knobs());
        jit::test_set_knobs(jit::TestKnobs {
            backend: Some(jit::OPT_ATOMIC),
            aot_opt: Some(true),
            hw_range: Some(true),
            lse2_trap: Some(false),
            last_bits: Some(true),
            ..jit::TestKnobs::NONE
        });
        let mut bytes = build_synthetic_pe(&[
            0xf0, 0x4c, 0x01, 0x09, // lock add [rcx],r9
            0x49, 0x83, 0xc1, 0xff, // add r9,-1
            0x75, 0xf6, 0xc3, // jne loop / ret
        ]);
        bytes.resize(0x3000, 0);
        bytes[0x86..0x88].copy_from_slice(&2u16.to_le_bytes());
        bytes[0xd0..0xd4].copy_from_slice(&0x3000u32.to_le_bytes());
        let data = 0x188 + 40;
        bytes[data..data + 5].copy_from_slice(b".data");
        for (off, val) in [
            (8, 0x1000u32),
            (12, 0x2000),
            (16, 0x1000),
            (20, 0x2000),
            (36, 0xc000_0040),
        ] {
            bytes[data + off..data + off + 4].copy_from_slice(&val.to_le_bytes());
        }
        let name = "locked.dll";
        let pe = crate::emu::verify::MappedPe::from_bytes(name, &bytes).unwrap();
        let ip = pe.base as u64 + 0x1000;
        let mut buf = vec![0; AOT_STUBS_BYTES / 4];
        let offs = unsafe { jit::aot_emit_stubs(buf.as_mut_ptr(), BUILD_VBASE) }.unwrap();
        let mut bc = Box::new(BlockCache::new());
        let mut tr = jit::TrScratch::new();
        // SAFETY: keep the first PE mapped until the inspector has mapped its
        // own copy elsewhere, so the two private ranges cannot coincide.
        let key = unsafe { module_key(pe.base, pe.size) };
        tr.aot_text = unsafe { super::super::format::region_text(pe.base, pe.size) };
        tr.aot_ram = unsafe { super::super::format::region_ram(pe.base, pe.size) };
        let (block, _) = unsafe {
            jit::aot_translate_with_spans(
                &mut *bc,
                ip,
                BUILD_VBASE + 0x1000,
                BUILD_VBASE,
                &offs,
                &mut Vec::new(),
                &mut tr,
            )
        }
        .unwrap();
        let cas = block.words[..block.main as usize]
            .iter()
            .position(|w| w & 0xffe0_fc00 == 0xc8a0_fc00)
            .expect("expected a private RAM guard and CASL");
        let offset = encode_sub_off(NativeSpanSection::Hot, cas as u32 * 4);
        let mut img = Image {
            stubs: offs,
            ..Image::default()
        };
        img.push_chunk(vec![(ip, 0x1000, block)], &offs, 0);
        let dir =
            std::env::temp_dir().join(format!("port_locked_{}_{:x}", std::process::id(), key.id()));
        std::fs::create_dir(&dir).unwrap();
        let pe_path = dir.join(name);
        let aot = dir.join("locked.aot");
        std::fs::write(&aot, encode(name, &key, &img, 0)).unwrap();
        let inspect = |source: &[u8]| {
            std::fs::write(&pe_path, source).unwrap();
            inspect_aot_file_sites(&aot, Some(&pe_path), &[(0x1000, offset)])
                .unwrap()
                .1
                .remove(0)
        };
        let original = inspect(&bytes);
        bytes[data + 39] |= 0x10; // IMAGE_SCN_MEM_SHARED invalidates the guard
        let changed = inspect(&bytes);
        std::fs::remove_dir_all(&dir).unwrap();
        drop(pe);
        assert_eq!(original.source, PcMapSource::AotRetranslateVerified);
        assert_ne!(changed.source, PcMapSource::AotRetranslateVerified);
    }

    #[test]
    fn existing_aot_image_without_pcmap_and_sidecar_roundtrip_and_legacy_match() {
        let pe_bytes = build_synthetic_pe(MULTI_INSN_BLOCK);
        let dir = std::env::temp_dir().join(format!(
            "port_pcmap_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pe_path = dir.join("synth_cas.dll");
        std::fs::write(&pe_path, &pe_bytes).unwrap();

        let pe = crate::emu::verify::MappedPe::load(&pe_path).expect("load synthetic PE");
        let block_rva = 0x1000u64;
        let ip = (pe.base as u64) + block_rva;
        let mut stub_buf = vec![0u32; AOT_STUBS_BYTES / 4];
        let offs = unsafe { jit::aot_emit_stubs(stub_buf.as_mut_ptr(), BUILD_VBASE) }.expect("stubs");
        let mut bc = Box::new(BlockCache::new());
        let bcp: *mut BlockCache = &mut *bc;
        let mut sc = Vec::new();
        let mut tr = jit::TrScratch::new();
        let (blk, spans) = unsafe {
            jit::aot_translate_with_spans(bcp, ip, BUILD_VBASE + 0x1000, BUILD_VBASE, &offs, &mut sc, &mut tr)
        }
        .expect("translate");

        // Locate the `lock cmpxchg` hot offset dynamically from the recorded spans.
        let cmpxchg_span = spans
            .iter()
            .find(|s| s.section == NativeSpanSection::Hot && s.guest_ip == ip + 5)
            .copied()
            .expect("cmpxchg span");
        let sample_sub_off = encode_sub_off(NativeSpanSection::Hot, cmpxchg_span.start_byte);

        // Build standard v9 `.aot` image WITHOUT `.pcmap` sidecar (simulating existing AOT cache).
        let mut img = Image { stubs: offs, ..Image::default() };
        img.push_chunk(vec![(ip, 0x1000, blk)], &offs, 0);
        let key = unsafe { module_key(pe.base, pe.size) };
        let aot_bytes = encode("synth_cas.dll", &key, &img, 0);
        let aot_path = dir.join(format!("synth_cas.dll-{:016x}.aot", key.id()));
        std::fs::write(&aot_path, &aot_bytes).unwrap();

        // 1. Live runtime backward-compatible path (existing `.aot` image, NO `.pcmap` sidecar).
        clear_live_span_cache();
        let (_n, _k, img_live, _) = crate::emu::aot::format::decode(&aot_bytes).expect("decode");
        let inst = unsafe {
            install_image("synth_cas.dll", pe.base, pe.size, img_live, Verify::None, true)
        }
        .expect("install existing aot");
        set_module_identity(inst.mi, AotModuleIdentity::from_key("synth_cas.dll", &key, FORMAT_VERSION));

        let live_site = crate::emu::aot::runtime::resolve_live_pc_site(
            "synth_cas.dll",
            block_rva,
            sample_sub_off,
        )
        .expect("resolve live site without pcmap");
        assert_eq!(live_site.source, PcMapSource::AotRetranslateVerified);
        assert_eq!(live_site.identity.key_id, key.id());
        assert_eq!(live_site.identity.codegen_hash, codegen_hash());
        assert_eq!(live_site.identity.format_version, FORMAT_VERSION);
        assert_eq!(live_site.guest_rva, Some(0x1005));
        assert!(live_site.guest_form.contains("cmpxchg"), "got {:?}", live_site.guest_form);
        assert!(live_site.arm64_word.is_some());
        test_uninstall();

        // 2. Offline existing `.aot` (no `.pcmap` sidecar) -> AotRetranslateVerified.
        let (off_id, off_sites) =
            inspect_aot_file_sites(&aot_path, Some(&pe_path), &[(block_rva, sample_sub_off)])
                .expect("offline inspect without sidecar");
        assert_eq!(off_id.key_id, key.id());
        assert_eq!(off_sites.len(), 1);
        assert_eq!(off_sites[0].source, PcMapSource::AotRetranslateVerified);
        assert_eq!(off_sites[0].guest_rva, Some(0x1005));
        assert!(off_sites[0].guest_form.contains("cmpxchg"));

        // 3. Opt-in `.pcmap` sidecar round-trip + strict identity validation.
        let pm_path = write_pcmap_sidecar(
            &dir,
            "synth_cas.dll",
            &key,
            vec![(ip, img.blocks[0].main * 4, img.blocks[0].words * 4, img.blocks[0].guest, spans)],
        )
        .expect("write pcmap");
        let loaded_pm = read_pcmap_file_in(&dir, &[], "synth_cas.dll", &key).expect("read pcmap");
        assert_eq!(loaded_pm.key, key);
        // Mismatched codegen_hash must reject sidecar.
        let bad_key = AotKey { codegen_hash: key.codegen_hash ^ 1, ..key };
        assert!(read_pcmap_file_in(&dir, &[], "synth_cas.dll", &bad_key).is_none());

        // Offline inspect now picks up the validated `.pcmap` sidecar!
        let (_id2, sidecar_sites) =
            inspect_aot_file_sites(&aot_path, Some(&pe_path), &[(block_rva, sample_sub_off)])
                .expect("offline inspect with sidecar");
        assert_eq!(sidecar_sites[0].source, PcMapSource::PcmapSidecar);
        assert_eq!(sidecar_sites[0].guest_rva, Some(0x1005));
        assert!(sidecar_sites[0].guest_form.contains("cmpxchg"));
        let _ = std::fs::remove_file(&pm_path);

        // 4. Legacy `.aot` (older `codegen_hash`, bit-for-bit matching code) -> LegacyAotExactCodeMatch;
        //    corrupted/changed code under older `codegen_hash` -> CodegenMismatchUnmapped (never guessed!).
        let legacy_key = AotKey { codegen_hash: 0x45f2_e646_98f6_883b, ..key };
        let legacy_aot_path = dir.join("synth_cas-legacy.aot");
        std::fs::write(&legacy_aot_path, encode("synth_cas.dll", &legacy_key, &img, 0)).unwrap();
        let (leg_id, leg_sites) =
            inspect_aot_file_sites(&legacy_aot_path, Some(&pe_path), &[(block_rva, sample_sub_off)])
                .expect("legacy exact match");
        assert_eq!(leg_id.codegen_hash, 0x45f2_e646_98f6_883b);
        assert_eq!(leg_sites[0].source, PcMapSource::LegacyAotExactCodeMatch);
        assert_eq!(leg_sites[0].guest_rva, Some(0x1005));

        // Perturb one hot instruction word in the legacy `.aot` -> must report CodegenMismatchUnmapped.
        let mut drifted = img;
        drifted.code[0] ^= 1;
        let drifted_path = dir.join("synth_cas-drifted.aot");
        std::fs::write(&drifted_path, encode("synth_cas.dll", &legacy_key, &drifted, 0)).unwrap();
        let (_dr_id, dr_sites) =
            inspect_aot_file_sites(&drifted_path, Some(&pe_path), &[(block_rva, sample_sub_off)])
                .expect("legacy drifted");
        assert_eq!(dr_sites[0].source, PcMapSource::CodegenMismatchUnmapped);
        assert_eq!(dr_sites[0].guest_rva, None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
