//! NVIDIA CUDA fatbin container (`0xBA55ED50`) and plain-PTX extractor.
//!
//! Extracts uncompressed, LZ4-block-compressed, or Zstandard-compressed PTX
//! payloads from user-supplied cubin/fatbin blobs passed to
//! `NvAPI_D3D12_CreateCubinComputeShader*` (or scanned offline from a DLL).
//! No NVIDIA code or shader data is bundled in this repository.

/// Little-endian magic for NVIDIA fatbin wrapper v1.
pub const FATBIN_MAGIC: u32 = 0xBA55_ED50;

const FATBIN_KIND_PTX: u16 = 1;
const FATBIN_FLAG_COMPRESSED: u32 = 0x0000_0040;
const FATBIN_FLAG_COMPRESSED_2: u32 = 0x0000_2000;
const ZSTD_FRAME_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Single extracted PTX source module from a fatbin (or standalone PTX buffer).
#[derive(Debug, Clone)]
pub struct PtxEntry {
    /// Target SM architecture number (e.g. `89` for `sm_89`, `120` for `sm_120`),
    /// or `0` when parsed from a standalone PTX buffer without a fatbin header.
    pub arch: u32,
    /// Raw fatbin entry flags (0 for standalone PTX).
    pub flags: u32,
    /// Null-trimmed PTX source text.
    pub ptx: String,
}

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

/// Bounds-checked Zstandard frame decompression for newer CUDA fatbin entries
/// (CUDA 13+ / PTX 9.x payloads tagged with `FATBIN_FLAG_COMPRESSED` whose
/// payload begins with the standard `0xFD2FB528` Zstd frame magic).
fn zstd_decompress_frame(src: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    if expected_len > 256 * 1024 * 1024 {
        return Err(format!("fatbin Zstd uncompressed size too large: {expected_len}"));
    }
    let mut out = vec![0u8; expected_len];
    let n = unsafe {
        zstd_sys::ZSTD_decompress(
            out.as_mut_ptr().cast(),
            expected_len,
            src.as_ptr().cast(),
            src.len(),
        )
    };
    if unsafe { zstd_sys::ZSTD_isError(n) } != 0 {
        let msg = unsafe {
            let p = zstd_sys::ZSTD_getErrorName(n);
            if p.is_null() {
                "unknown error".to_string()
            } else {
                std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        return Err(format!("fatbin Zstd decompress failed: {msg}"));
    }
    out.truncate(n);
    Ok(out)
}

/// Bounds-checked LZ4 raw block decompression matching NVIDIA fatbin entries.
pub fn lz4_decompress_block(src: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    if expected_len > 256 * 1024 * 1024 {
        return Err(format!("fatbin LZ4 uncompressed size too large: {expected_len}"));
    }
    let mut out = Vec::with_capacity(expected_len);
    let mut i = 0usize;
    let n = src.len();
    while i < n && out.len() < expected_len {
        let tok = src[i];
        i += 1;
        let mut lit = (tok >> 4) as usize;
        if lit == 15 {
            loop {
                if i >= n {
                    return Err("fatbin LZ4 truncated literal length".into());
                }
                let x = src[i] as usize;
                i += 1;
                lit = lit.saturating_add(x);
                if x != 255 {
                    break;
                }
            }
        }
        if i.saturating_add(lit) > n {
            return Err("fatbin LZ4 truncated literal payload".into());
        }
        let take = lit.min(expected_len.saturating_sub(out.len()));
        out.extend_from_slice(&src[i..i + take]);
        i += lit;
        if out.len() >= expected_len || i + 2 > n {
            break;
        }
        let off = (src[i] as usize) | ((src[i + 1] as usize) << 8);
        i += 2;
        if off == 0 {
            break;
        }
        if off > out.len() {
            return Err(format!(
                "fatbin LZ4 match offset {off} exceeds output len {}",
                out.len()
            ));
        }
        let mut ml = ((tok & 0x0F) as usize) + 4;
        if (tok & 0x0F) == 15 {
            loop {
                if i >= n {
                    break;
                }
                let x = src[i] as usize;
                i += 1;
                ml = ml.saturating_add(x);
                if x != 255 {
                    break;
                }
            }
        }
        let copy_len = ml.min(expected_len.saturating_sub(out.len()));
        for _ in 0..copy_len {
            let byte = out[out.len() - off];
            out.push(byte);
        }
    }
    Ok(out)
}

fn trim_nul_latin1(bytes: &[u8]) -> String {
    let end = bytes.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1);
    bytes[..end].iter().map(|&c| c as char).collect()
}

fn looks_like_ptx(bytes: &[u8]) -> bool {
    let probe = &bytes[..bytes.len().min(1024)];
    probe.windows(8).any(|w| w == b".version")
}

/// Compression breakdown for PTX entries inside a CUDA fatbin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FatbinCompressionCounts {
    pub uncompressed: usize,
    pub lz4: usize,
    pub zstd: usize,
}

/// Count compression kinds used by PTX entries inside a single fatbin v1 slice
/// without decompressing payloads.
pub fn count_ptx_compressions(blob: &[u8]) -> FatbinCompressionCounts {
    let mut counts = FatbinCompressionCounts::default();
    if blob.len() < 16 || rd_u32(blob, 0) != Some(FATBIN_MAGIC) {
        return counts;
    }
    let ver = rd_u16(blob, 4).unwrap_or(0);
    let hsz = rd_u16(blob, 6).unwrap_or(0) as usize;
    let body_sz = rd_u64(blob, 8).unwrap_or(0) as usize;
    if ver != 1 || hsz < 16 || hsz.saturating_add(body_sz) > blob.len() {
        return counts;
    }
    let mut cur = hsz;
    let end = hsz + body_sz;
    while cur + 16 <= end {
        let kind = rd_u16(blob, cur).unwrap();
        let ehsz = rd_u32(blob, cur + 4).unwrap() as usize;
        let psz = rd_u64(blob, cur + 8).unwrap() as usize;
        if ehsz < 16 || cur.saturating_add(ehsz).saturating_add(psz) > end {
            break;
        }
        if kind == FATBIN_KIND_PTX {
            let csz = if ehsz >= 20 { rd_u32(blob, cur + 16).unwrap() as usize } else { psz };
            let flags = if ehsz >= 24 { rd_u32(blob, cur + 20).unwrap() } else { 0 };
            let decsz = if ehsz >= 64 { rd_u32(blob, cur + 56).unwrap() as usize } else { 0 };
            if (flags & (FATBIN_FLAG_COMPRESSED | FATBIN_FLAG_COMPRESSED_2)) != 0 && decsz > 0 {
                let pay = &blob[cur + ehsz..cur + ehsz + psz];
                let slice = if csz > 0 && csz <= pay.len() { &pay[..csz] } else { pay };
                if slice.starts_with(&ZSTD_FRAME_MAGIC) {
                    counts.zstd += 1;
                } else {
                    counts.lz4 += 1;
                }
            } else {
                counts.uncompressed += 1;
            }
        }
        cur += ehsz + psz;
    }
    counts
}

/// Extract all PTX entries from a CUDA fatbin (or a standalone PTX text blob).
pub fn extract_ptx_entries(blob: &[u8]) -> Result<Vec<PtxEntry>, String> {
    if blob.is_empty() {
        return Err("empty cubin/fatbin blob".into());
    }
    if blob.len() >= 16 && rd_u32(blob, 0) == Some(FATBIN_MAGIC) {
        let ver = rd_u16(blob, 4).unwrap_or(0);
        let hsz = rd_u16(blob, 6).unwrap_or(0) as usize;
        let body_sz = rd_u64(blob, 8).unwrap_or(0) as usize;
        if ver != 1 || hsz < 16 || hsz.saturating_add(body_sz) > blob.len() {
            return Err(format!(
                "invalid fatbin header (ver={ver}, hsz={hsz}, body_sz={body_sz}, len={})",
                blob.len()
            ));
        }
        let mut entries = Vec::new();
        let mut cur = hsz;
        let end = hsz + body_sz;
        while cur + 16 <= end {
            let kind = rd_u16(blob, cur).unwrap();
            let ehsz = rd_u32(blob, cur + 4).unwrap() as usize;
            let psz = rd_u64(blob, cur + 8).unwrap() as usize;
            if ehsz < 16 || cur.saturating_add(ehsz).saturating_add(psz) > end {
                break;
            }
            if kind == FATBIN_KIND_PTX {
                let csz = if ehsz >= 20 {
                    rd_u32(blob, cur + 16).unwrap() as usize
                } else {
                    psz
                };
                let flags = if ehsz >= 24 {
                    rd_u32(blob, cur + 20).unwrap()
                } else {
                    0
                };
                let arch = if ehsz >= 32 {
                    rd_u32(blob, cur + 28).unwrap()
                } else {
                    0
                };
                let decsz = if ehsz >= 64 {
                    rd_u32(blob, cur + 56).unwrap() as usize
                } else {
                    0
                };
                let pay = &blob[cur + ehsz..cur + ehsz + psz];
                let raw = if (flags & (FATBIN_FLAG_COMPRESSED | FATBIN_FLAG_COMPRESSED_2)) != 0
                    && decsz > 0
                {
                    let slice = if csz > 0 && csz <= pay.len() {
                        &pay[..csz]
                    } else {
                        pay
                    };
                    if slice.starts_with(&ZSTD_FRAME_MAGIC) {
                        zstd_decompress_frame(slice, decsz)?
                    } else {
                        lz4_decompress_block(slice, decsz)?
                    }
                } else {
                    pay.to_vec()
                };
                if looks_like_ptx(&raw) {
                    entries.push(PtxEntry {
                        arch,
                        flags,
                        ptx: trim_nul_latin1(&raw),
                    });
                }
            }
            cur += ehsz + psz;
        }
        if entries.is_empty() {
            return Err("fatbin contains no readable (unencrypted) PTX entries".into());
        }
        return Ok(entries);
    }

    if looks_like_ptx(blob) {
        let ptx = trim_nul_latin1(blob);
        let arch = parse_target_arch(&ptx);
        return Ok(vec![PtxEntry { arch, flags: 0, ptx }]);
    }

    // Some callers pass a single fatbin wrapper embedded behind a 24-byte
    // `__fatBinC_Wrapper_t` header (magic `0x466243B1`) or unpadded prefix;
    // reject raw SASS ELF explicitly with a clear diagnostic.
    if blob.starts_with(b"\x7fELF") {
        return Err("raw CUBIN ELF (no PTX) is not supported; fatbin/PTX is required".into());
    }
    Err(format!(
        "unrecognized cubin/PTX blob (len={}, head={:02x?})",
        blob.len(),
        &blob[..blob.len().min(8)]
    ))
}

fn parse_target_arch(ptx: &str) -> u32 {
    for line in ptx.lines().take(64) {
        let s = line.trim();
        if let Some(rest) = s.strip_prefix(".target") {
            let tok = rest.trim().split([',', ' ', '\t', '\r']).next().unwrap_or("");
            if let Some(num) = tok.strip_prefix("sm_").or_else(|| tok.strip_prefix("compute_")) {
                let digits: String = num.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(v) = digits.parse::<u32>() {
                    return v;
                }
            }
        }
    }
    0
}

/// True if `ptx` declares `.entry <name>`.
pub fn ptx_contains_entry(ptx: &str, name: &str) -> bool {
    let bytes = ptx.as_bytes();
    let needle = b".entry";
    let mut i = 0;
    while i + needle.len() < bytes.len() {
        if &bytes[i..i + needle.len()] == needle
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && bytes[i + needle.len()].is_ascii_whitespace()
        {
            let mut j = i + needle.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let start = j;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'$')
            {
                j += 1;
            }
            if &ptx[start..j] == name {
                return true;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

/// Select the best PTX entry from `blob` (optionally requiring `entry_name`).
///
/// Prefers `sm_89` (broadest clean tensor/PTX support without newer
/// Blackwell-only extensions), otherwise the lowest `arch >= 75` matching
/// entry, falling back to the highest available architecture.
pub fn select_ptx(blob: &[u8], entry_name: Option<&str>) -> Result<PtxEntry, String> {
    let entries = extract_ptx_entries(blob)?;
    let want = entry_name.filter(|s| !s.is_empty());
    let mut cands: Vec<PtxEntry> = match want {
        Some(name) => entries
            .into_iter()
            .filter(|e| ptx_contains_entry(&e.ptx, name))
            .collect(),
        None => entries,
    };
    if cands.is_empty() {
        return Err(format!(
            "no PTX entry matches kernel {:?}",
            want.unwrap_or("<default>")
        ));
    }
    if let Some(pos) = cands.iter().position(|e| e.arch == 89) {
        return Ok(cands.swap_remove(pos));
    }
    cands.sort_by_key(|e| {
        if e.arch >= 75 {
            (0u8, e.arch)
        } else {
            (1u8, u32::MAX - e.arch)
        }
    });
    Ok(cands.swap_remove(0))
}

/// Scan an arbitrary binary image (such as a PE DLL) for all valid fatbin v1
/// slices, returning `(file_offset, slice)` pairs.
pub fn scan_all_fatbins(image: &[u8]) -> Vec<(usize, &[u8])> {
    let magic = FATBIN_MAGIC.to_le_bytes();
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 16 <= image.len() {
        let Some(rel) = image[off..].windows(4).position(|w| w == magic) else {
            break;
        };
        off += rel;
        let ver = rd_u16(image, off + 4).unwrap_or(0);
        let hsz = rd_u16(image, off + 6).unwrap_or(0) as usize;
        let sz = rd_u64(image, off + 8).unwrap_or(0) as usize;
        if ver == 1 && hsz == 16 && sz >= 16 && off.saturating_add(hsz + sz) <= image.len() {
            out.push((off, &image[off..off + hsz + sz]));
            off += hsz + sz;
        } else {
            off += 4;
        }
    }
    out
}

/// FNV-1a 64-bit hash used for cache keys and shader diagnostics.
pub fn fnv1a_64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Second independent 64-bit hash (FNV-1a with rotated seed) for 128-bit keys.
pub fn fnv1a_128(data: &[u8], tag: &str) -> u128 {
    let lo = fnv1a_64(data);
    let mut h: u64 = 0x8422_2325_cbf2_9ce4 ^ (data.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for &b in tag.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for &b in data.iter().rev() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (u128::from(h) << 64) | u128::from(lo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_plain_ptx_and_matches_entry() {
        let src = b".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry foo(.param .u32 a)\n{\nret;\n}\n\0\0";
        let e = select_ptx(src, Some("foo")).unwrap();
        assert_eq!(e.arch, 89);
        assert!(ptx_contains_entry(&e.ptx, "foo"));
        assert!(!ptx_contains_entry(&e.ptx, "fo"));
        assert!(select_ptx(src, Some("bar")).is_err());
    }

    #[test]
    fn extracts_uncompressed_fatbin_and_prefers_sm89() {
        let make_entry = |arch: u32, ptx: &[u8]| -> Vec<u8> {
            let mut v = vec![0u8; 64];
            v[0..2].copy_from_slice(&1u16.to_le_bytes()); // PTX
            v[4..8].copy_from_slice(&64u32.to_le_bytes()); // ehsz
            let psz = (ptx.len() + 7) & !7;
            v[8..16].copy_from_slice(&(psz as u64).to_le_bytes());
            v[28..32].copy_from_slice(&arch.to_le_bytes());
            v.extend_from_slice(ptx);
            v.resize(64 + psz, 0);
            v
        };
        let e120 = make_entry(120, b".version 8.7\n.target sm_120\n.visible .entry k() {}\0");
        let e89 = make_entry(89, b".version 8.3\n.target sm_89\n.visible .entry k() {}\0");
        let body_len = e120.len() + e89.len();
        let mut fb = Vec::new();
        fb.extend_from_slice(&FATBIN_MAGIC.to_le_bytes());
        fb.extend_from_slice(&1u16.to_le_bytes());
        fb.extend_from_slice(&16u16.to_le_bytes());
        fb.extend_from_slice(&(body_len as u64).to_le_bytes());
        fb.extend_from_slice(&e120);
        fb.extend_from_slice(&e89);

        let sel = select_ptx(&fb, Some("k")).unwrap();
        assert_eq!(sel.arch, 89);
        assert!(sel.ptx.contains("sm_89"));
        assert_eq!(scan_all_fatbins(&fb).len(), 1);
    }

    #[test]
    fn extracts_zstd_compressed_fatbin() {
        let ptx = b".version 9.4\n.target sm_89\n.visible .entry kz() { ret; }\0";
        let bound = unsafe { zstd_sys::ZSTD_compressBound(ptx.len()) };
        let mut comp = vec![0u8; bound];
        let csz = unsafe {
            zstd_sys::ZSTD_compress(comp.as_mut_ptr().cast(), bound, ptx.as_ptr().cast(), ptx.len(), 3)
        };
        assert_eq!(unsafe { zstd_sys::ZSTD_isError(csz) }, 0);
        comp.truncate(csz);
        assert!(comp.starts_with(&ZSTD_FRAME_MAGIC));

        let mut entry = vec![0u8; 64];
        entry[0..2].copy_from_slice(&1u16.to_le_bytes());
        entry[4..8].copy_from_slice(&64u32.to_le_bytes());
        let psz = (comp.len() + 7) & !7;
        entry[8..16].copy_from_slice(&(psz as u64).to_le_bytes());
        entry[16..20].copy_from_slice(&(csz as u32).to_le_bytes());
        entry[20..24].copy_from_slice(&FATBIN_FLAG_COMPRESSED.to_le_bytes());
        entry[28..32].copy_from_slice(&89u32.to_le_bytes());
        entry[56..60].copy_from_slice(&(ptx.len() as u32).to_le_bytes());
        entry.extend_from_slice(&comp);
        entry.resize(64 + psz, 0);

        let mut fb = Vec::new();
        fb.extend_from_slice(&FATBIN_MAGIC.to_le_bytes());
        fb.extend_from_slice(&1u16.to_le_bytes());
        fb.extend_from_slice(&16u16.to_le_bytes());
        fb.extend_from_slice(&(entry.len() as u64).to_le_bytes());
        fb.extend_from_slice(&entry);

        let sel = select_ptx(&fb, Some("kz")).unwrap();
        assert_eq!(sel.arch, 89);
        assert!(sel.ptx.contains(".entry kz()"));
    }

    #[test]
    fn rejects_raw_elf() {
        assert!(extract_ptx_entries(b"\x7fELF\x02\x01\x01\x00").is_err());
    }
}
