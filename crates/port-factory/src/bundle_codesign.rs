//! Fast, honest macOS `.app` code-signature verification and signing-receipt tracking.
//!
//! Large Windows PC games can ship 100+ GiB of read-only assets inside
//! `Contents/Resources/Game/`. Apple's single-threaded `codesign --verify --deep --strict`
//! hashes every byte on one core, which takes several minutes per invocation — and doing
//! that immediately after `codesign --force --sign -` already hashed the exact same payload
//! wastes another full disk read pass.
//!
//! This module avoids redundant single-threaded re-hashing **without silently skipping
//! verification**:
//! 1. Runs `codesign --verify --strict --ignore-resources <App>.app` for the outer
//!    signature and `Info.plist`. Checks each nested code object separately against
//!    the signed requirement or digest in `CodeResources`.
//! 2. Reads the Mach-O `LC_CODE_SIGNATURE` `CS_CodeDirectory` from `CFBundleExecutable`,
//!    computes its exact full SHA-256 `CDHash`, and cryptographically verifies that
//!    `SHA256(Contents/_CodeSignature/CodeResources)` equals `CodeDirectory` special slot `-3`
//!    (`CSSLOT_RESOURCEDIR`).
//! 3. Walks `Contents/` to verify the exact sealed file set matches `CodeResources` `files2`
//!    (catching any added unsealed file, deleted sealed file, or modified symlink target).
//! 4. Always hashes all non-`Game/` resources (`game.toml`, manifests, shaders, AOT caches)
//!    byte-for-byte.
//! 5. For `Resources/Game/` files:
//!    - If `full_rehash` is false and an external signing/verification receipt matching this
//!      exact `(cdhash, coderesources_sha256)` exists with identical `(dev, ino, size, mtime)`
//!      for every file, reports the receipt match honestly (and tells the caller `--full`
//!      forces a full re-hash).
//!    - Otherwise (no receipt, `--full`, copied to another directory/SSD where `dev`/`ino`
//!      differs, or any file edited/touched), hashes every uncached/changed file in parallel
//!      via hardware-accelerated `CommonCrypto` `CC_SHA256` and verifies
//!      every single digest against `CodeResources` `files2[path].hash2`.
//!
//! Set `PORT_BUNDLE_VERIFY_THREADS` to cap file hashing, AppleDouble inspection and
//! nested signature verification. The default uses available parallelism.
//! Receipts stay outside the signed app in
//! `~/Library/Caches/port-factory/bundle-verify-receipts/<cdhash>.tsv`.

use crate::bundle_common::{
    appledouble_sibling_name, codesign_verify_deep_strict, extract_plist_string,
    is_valid_macos_appledouble_file, volume_supports_native_xattrs,
};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

// ============================================================================
// 1. Hardware-Accelerated SHA-256 (CommonCrypto on macOS, pure-Rust fallback)
// ============================================================================

#[cfg(target_os = "macos")]
mod sha256_impl {
    use std::ffi::c_void;
    use std::io::Read;
    use std::path::Path;

    #[repr(C)]
    struct CcSha256Ctx {
        count: [u32; 2],
        hash: [u32; 8],
        wbuf: [u32; 16],
    }

    extern "C" {
        fn CC_SHA256_Init(c: *mut CcSha256Ctx) -> i32;
        fn CC_SHA256_Update(c: *mut CcSha256Ctx, data: *const c_void, len: u32) -> i32;
        fn CC_SHA256_Final(md: *mut u8, c: *mut CcSha256Ctx) -> i32;
    }

    pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
        let mut ctx = CcSha256Ctx {
            count: [0; 2],
            hash: [0; 8],
            wbuf: [0; 16],
        };
        let mut out = [0u8; 32];
        unsafe {
            CC_SHA256_Init(&mut ctx);
            for chunk in data.chunks(1024 * 1024) {
                CC_SHA256_Update(&mut ctx, chunk.as_ptr().cast(), chunk.len() as u32);
            }
            CC_SHA256_Final(out.as_mut_ptr(), &mut ctx);
        }
        out
    }

    pub fn sha256_file(path: &Path) -> std::io::Result<[u8; 32]> {
        let mut file = std::fs::File::open(path)?;
        let mut ctx = CcSha256Ctx {
            count: [0; 2],
            hash: [0; 8],
            wbuf: [0; 16],
        };
        let mut buf = vec![0u8; 2 * 1024 * 1024];
        unsafe {
            CC_SHA256_Init(&mut ctx);
        }
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            unsafe {
                CC_SHA256_Update(&mut ctx, buf.as_ptr().cast(), n as u32);
            }
        }
        let mut out = [0u8; 32];
        unsafe {
            CC_SHA256_Final(out.as_mut_ptr(), &mut ctx);
        }
        Ok(out)
    }
}

#[cfg(not(target_os = "macos"))]
mod sha256_impl {
    use std::io::Read;
    use std::path::Path;

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    struct Sha256 {
        h: [u32; 8],
        buf: [u8; 64],
        buf_len: usize,
        total_bits: u64,
    }

    impl Sha256 {
        fn new() -> Self {
            Self {
                h: [
                    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                    0x1f83d9ab, 0x5be0cd19,
                ],
                buf: [0; 64],
                buf_len: 0,
                total_bits: 0,
            }
        }

        fn compress(&mut self, block: &[u8; 64]) {
            let mut w = [0u32; 64];
            for i in 0..16 {
                w[i] = u32::from_be_bytes([
                    block[4 * i],
                    block[4 * i + 1],
                    block[4 * i + 2],
                    block[4 * i + 3],
                ]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let temp1 = h
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let temp2 = s0.wrapping_add(maj);
                h = g;
                g = f;
                f = e;
                e = d.wrapping_add(temp1);
                d = c;
                c = b;
                b = a;
                a = temp1.wrapping_add(temp2);
            }
            self.h[0] = self.h[0].wrapping_add(a);
            self.h[1] = self.h[1].wrapping_add(b);
            self.h[2] = self.h[2].wrapping_add(c);
            self.h[3] = self.h[3].wrapping_add(d);
            self.h[4] = self.h[4].wrapping_add(e);
            self.h[5] = self.h[5].wrapping_add(f);
            self.h[6] = self.h[6].wrapping_add(g);
            self.h[7] = self.h[7].wrapping_add(h);
        }

        fn update(&mut self, mut data: &[u8]) {
            self.total_bits = self.total_bits.wrapping_add((data.len() as u64) * 8);
            if self.buf_len > 0 {
                let take = (64 - self.buf_len).min(data.len());
                self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
                self.buf_len += take;
                data = &data[take..];
                if self.buf_len == 64 {
                    let block = self.buf;
                    self.compress(&block);
                    self.buf_len = 0;
                }
            }
            while data.len() >= 64 {
                let block: [u8; 64] = data[..64].try_into().unwrap();
                self.compress(&block);
                data = &data[64..];
            }
            if !data.is_empty() {
                self.buf[..data.len()].copy_from_slice(data);
                self.buf_len = data.len();
            }
        }

        fn finalize(mut self) -> [u8; 32] {
            let bits = self.total_bits;
            self.buf[self.buf_len] = 0x80;
            self.buf_len += 1;
            if self.buf_len > 56 {
                for b in &mut self.buf[self.buf_len..] {
                    *b = 0;
                }
                let block = self.buf;
                self.compress(&block);
                self.buf = [0; 64];
                self.buf_len = 0;
            } else {
                for b in &mut self.buf[self.buf_len..56] {
                    *b = 0;
                }
            }
            self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
            let block = self.buf;
            self.compress(&block);
            let mut out = [0u8; 32];
            for (i, w) in self.h.iter().enumerate() {
                out[4 * i..4 * i + 4].copy_from_slice(&w.to_be_bytes());
            }
            out
        }
    }

    pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(data);
        h.finalize()
    }

    pub fn sha256_file(path: &Path) -> std::io::Result<[u8; 32]> {
        let mut file = std::fs::File::open(path)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Ok(h.finalize())
    }
}

pub use sha256_impl::{sha256_bytes, sha256_file};

/// Compute the SHA-1 digest of `data` (used only for Apple signing certificate fingerprints).
pub(crate) fn sha1_bytes(data: &[u8]) -> [u8; 20] {
    let mut h = [
        0x6745_2301_u32,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let compress = |h: &mut [u32; 5], block: &[u8]| {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = *h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999_u32),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(delta);
        }
    };
    let chunks = data.chunks_exact(64);
    let rem = chunks.remainder();
    for block in chunks {
        compress(&mut h, block);
    }
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let total = if rem.len() < 56 { 64 } else { 128 };
    let bit_len = (data.len() as u64) << 3;
    tail[total - 8..total].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut h, &tail[..64]);
    if total == 128 {
        compress(&mut h, &tail[64..128]);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode_32(s: &str) -> Option<[u8; 32]> {
    let b = s.trim().as_bytes();
    if b.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let nibble = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    for i in 0..32 {
        out[i] = (nibble(b[2 * i])? << 4) | nibble(b[2 * i + 1])?;
    }
    Some(out)
}

// ============================================================================
// 2. Mach-O LC_CODE_SIGNATURE / CS_CodeDirectory Reader
// ============================================================================

/// Sealed cryptographic anchors extracted from a signed Mach-O `CS_CodeDirectory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachoCodeDirInfo {
    /// Full 64-hex SHA-256 CDHash of the primary SHA-256 `CodeDirectory` blob.
    pub cdhash_full_hex: String,
    /// Special slot `-3` (`CSSLOT_RESOURCEDIR`): expected SHA-256 of `Contents/_CodeSignature/CodeResources`.
    pub resource_dir_sha256: [u8; 32],
}

fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn read_u32_be(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

/// Extract the SHA-256 `CDHash` and sealed `CodeResources` digest (special slot `-3`)
/// from a signed Mach-O 64-bit or universal (fat) executable.
pub fn read_macho_code_directory_info(macho_path: &Path) -> Result<MachoCodeDirInfo> {
    let data = fs::read(macho_path)
        .with_context(|| format!("reading Mach-O {}", macho_path.display()))?;
    parse_macho_code_directory_info(&data)
        .with_context(|| format!("parsing LC_CODE_SIGNATURE in {}", macho_path.display()))
}

pub fn parse_macho_code_directory_info(data: &[u8]) -> Result<MachoCodeDirInfo> {
    if data.len() < 32 {
        bail!("Mach-O file too short");
    }
    let slice = match read_u32_be(data, 0).unwrap_or(0) {
        0xCAFE_BABE => {
            // Fat/universal Mach-O: prefer arm64 (`0x0100_000C`), else first slice.
            let nfat = read_u32_be(data, 4).unwrap_or(0) as usize;
            let mut chosen: Option<(usize, usize)> = None;
            for i in 0..nfat {
                let entry_off = 8 + i * 20;
                let Some(cputype) = read_u32_be(data, entry_off) else {
                    break;
                };
                let Some(off) = read_u32_be(data, entry_off + 8) else {
                    break;
                };
                let Some(sz) = read_u32_be(data, entry_off + 12) else {
                    break;
                };
                let pair = (off as usize, sz as usize);
                if cputype == 0x0100_000C {
                    chosen = Some(pair);
                    break;
                }
                if chosen.is_none() {
                    chosen = Some(pair);
                }
            }
            let (off, sz) = chosen.ok_or_else(|| anyhow!("no slice in universal Mach-O"))?;
            data.get(off..off + sz)
                .ok_or_else(|| anyhow!("universal Mach-O slice out of bounds"))?
        }
        _ => data,
    };

    let magic_le = read_u32_le(slice, 0).unwrap_or(0);
    if magic_le != 0xFEED_FACF {
        bail!("unsupported Mach-O magic 0x{magic_le:08x} (expected 64-bit little-endian)");
    }
    let ncmds = read_u32_le(slice, 16).ok_or_else(|| anyhow!("truncated Mach-O header"))? as usize;
    let mut off = 32usize; // sizeof(mach_header_64)
    let mut sig_range: Option<(usize, usize)> = None;
    for _ in 0..ncmds {
        let cmd = read_u32_le(slice, off).ok_or_else(|| anyhow!("truncated load command"))?;
        let cmdsize =
            read_u32_le(slice, off + 4).ok_or_else(|| anyhow!("truncated load command size"))?
                as usize;
        if cmdsize < 8 || off + cmdsize > slice.len() {
            bail!("invalid Mach-O load command size {cmdsize}");
        }
        if cmd == 0x1D {
            // LC_CODE_SIGNATURE (linkedit_data_command)
            let dataoff = read_u32_le(slice, off + 8)
                .ok_or_else(|| anyhow!("truncated LC_CODE_SIGNATURE"))?
                as usize;
            let datasize = read_u32_le(slice, off + 12)
                .ok_or_else(|| anyhow!("truncated LC_CODE_SIGNATURE"))?
                as usize;
            sig_range = Some((dataoff, datasize));
            break;
        }
        off += cmdsize;
    }

    let (sig_off, sig_sz) =
        sig_range.ok_or_else(|| anyhow!("Mach-O lacks LC_CODE_SIGNATURE load command"))?;
    let sb = slice
        .get(sig_off..sig_off.saturating_add(sig_sz))
        .ok_or_else(|| anyhow!("LC_CODE_SIGNATURE range out of bounds"))?;

    let sb_magic = read_u32_be(sb, 0).ok_or_else(|| anyhow!("truncated SuperBlob"))?;
    if sb_magic != 0xFADE_0CC0 {
        bail!("unexpected SuperBlob magic 0x{sb_magic:08x}");
    }
    let sb_count = read_u32_be(sb, 8).ok_or_else(|| anyhow!("truncated SuperBlob count"))? as usize;

    for i in 0..sb_count {
        let idx_off = 12 + i * 8;
        let Some(blob_off) = read_u32_be(sb, idx_off + 4).map(|v| v as usize) else {
            break;
        };
        let Some(cd_magic) = read_u32_be(sb, blob_off) else {
            continue;
        };
        if cd_magic != 0xFADE_0C02 {
            continue;
        }
        let cd_len = read_u32_be(sb, blob_off + 4)
            .ok_or_else(|| anyhow!("truncated CodeDirectory length"))? as usize;
        let cd_blob = sb
            .get(blob_off..blob_off.saturating_add(cd_len))
            .ok_or_else(|| anyhow!("CodeDirectory blob out of bounds"))?;
        if cd_blob.len() < 40 {
            continue;
        }
        let hash_offset = read_u32_be(cd_blob, 16).unwrap_or(0) as usize;
        let n_special = read_u32_be(cd_blob, 24).unwrap_or(0) as usize;
        let hash_size = cd_blob[36] as usize;
        let hash_type = cd_blob[37];
        // hash_type == 2 => CS_HASHTYPE_SHA256 (32 bytes)
        if hash_type == 2 && hash_size == 32 && n_special >= 3 && hash_offset >= 3 * 32 {
            let slot3_start = hash_offset - 3 * 32;
            let slot3_slice = cd_blob
                .get(slot3_start..slot3_start + 32)
                .ok_or_else(|| anyhow!("CodeDirectory slot -3 out of bounds"))?;
            let mut resource_dir_sha256 = [0u8; 32];
            resource_dir_sha256.copy_from_slice(slot3_slice);
            let cdhash = sha256_bytes(cd_blob);
            return Ok(MachoCodeDirInfo {
                cdhash_full_hex: hex_encode(&cdhash),
                resource_dir_sha256,
            });
        }
    }

    bail!("no SHA-256 CodeDirectory with resource directory slot (-3) found")
}

// ============================================================================
// 3. CodeResources XML Plist (`files2`) Parser
// ============================================================================

/// One entry in `Contents/_CodeSignature/CodeResources` -> `files2`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeResourcesEntry {
    pub hash2: Option<[u8; 32]>,
    pub symlink: Option<String>,
    pub optional: bool,
    pub cdhash: Option<Vec<u8>>,
    pub requirement: Option<String>,
}

impl CodeResourcesEntry {
    /// Returns `true` when this `files2` entry seals a nested code object (helper binary,
    /// dylib, framework, XPC service, plugin, etc.) by `cdhash` and/or designated `requirement`.
    pub fn is_nested_code(&self) -> bool {
        self.cdhash.is_some() || self.requirement.is_some()
    }
}

fn xml_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
            } else {
                out.push('&');
                out.push_str(ent);
                out.push(';');
            }
            rest = &rest[semi + 1..];
        } else {
            out.push('&');
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let chunks = data.chunks_exact(3);
    let rem = chunks.remainder();
    for c in chunks {
        let n = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
    }
    match rem {
        [a] => {
            let n = (*a as u32) << 16;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push_str("==");
        }
        [a, b] => {
            let n = ((*a as u32) << 16) | ((*b as u32) << 8);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Strictly decode RFC 4648 URL-safe base64 without padding (`-` and `_`, no whitespace or `=`).
pub(crate) fn base64_url_decode_no_pad(raw: &str) -> Result<Vec<u8>> {
    let bytes = raw.as_bytes();
    if bytes.len() % 4 == 1 {
        bail!("invalid base64url length");
    }
    let val = |b: u8| -> Result<u8> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'-' => Ok(62),
            b'_' => Ok(63),
            other => bail!("invalid base64url byte 0x{other:02x}"),
        }
    };
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let chunks = bytes.chunks_exact(4);
    let rem = chunks.remainder();
    for c in chunks {
        let (a, b, c2, d) = (val(c[0])?, val(c[1])?, val(c[2])?, val(c[3])?);
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c2 >> 2));
        out.push((c2 << 6) | d);
    }
    match rem {
        [] => {}
        [x, y] => {
            let (a, b) = (val(*x)?, val(*y)?);
            if b & 0x0f != 0 {
                bail!("invalid trailing base64url bits");
            }
            out.push((a << 2) | (b >> 4));
        }
        [x, y, z] => {
            let (a, b, c2) = (val(*x)?, val(*y)?, val(*z)?);
            if c2 & 0x03 != 0 {
                bail!("invalid trailing base64url bits");
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c2 >> 2));
        }
        _ => unreachable!(),
    }
    Ok(out)
}

pub(crate) fn base64_decode(raw: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(raw.len() * 3 / 4);
    let mut vals = [0u8; 4];
    let mut count = 0usize;
    let mut pad = 0usize;

    for &b in raw.as_bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            vals[count] = 0;
            count += 1;
            pad += 1;
        } else {
            let v = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                other => bail!("invalid base64 byte 0x{other:02x}"),
            };
            vals[count] = v;
            count += 1;
        }
        if count == 4 {
            out.push((vals[0] << 2) | (vals[1] >> 4));
            if pad < 2 {
                out.push((vals[1] << 4) | (vals[2] >> 2));
            }
            if pad < 1 {
                out.push((vals[2] << 6) | vals[3]);
            }
            count = 0;
            pad = 0;
        }
    }
    if count != 0 {
        bail!("truncated base64 data");
    }
    Ok(out)
}

/// Extract the inner XML between the matching `<dict>` and `</dict>` starting at `start_pos`
/// (which must point to `<dict>`).
fn extract_balanced_dict(xml: &str, start_pos: usize) -> Option<(&str, usize)> {
    let rest = &xml[start_pos..];
    if !rest.starts_with("<dict>") {
        return None;
    }
    let mut depth = 0usize;
    let mut i = start_pos;
    let bytes = xml.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let tail = &xml[i..];
            if tail.starts_with("<dict>") {
                depth += 1;
                i += "<dict>".len();
                continue;
            } else if tail.starts_with("</dict>") {
                depth -= 1;
                if depth == 0 {
                    return Some((&xml[start_pos + "<dict>".len()..i], i + "</dict>".len()));
                }
                i += "</dict>".len();
                continue;
            }
        }
        i += 1;
    }
    None
}

fn find_next_tag<'a>(xml: &'a str, from: usize, tag: &str) -> Option<(String, usize)> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let rel_start = xml[from..].find(&open)?;
    let body_start = from + rel_start + open.len();
    let rel_end = xml[body_start..].find(&close)?;
    let body = &xml[body_start..body_start + rel_end];
    Some((body.to_string(), body_start + rel_end + close.len()))
}

/// Parse the `<key>files2</key><dict>...</dict>` map from `Contents/_CodeSignature/CodeResources`.
pub fn parse_code_resources_files2(plist_xml: &str) -> Result<BTreeMap<String, CodeResourcesEntry>> {
    let marker = "<key>files2</key>";
    let pos = plist_xml
        .find(marker)
        .ok_or_else(|| anyhow!("CodeResources missing <key>files2</key> section"))?;
    let after = pos + marker.len();
    let dict_rel = plist_xml[after..]
        .find("<dict>")
        .ok_or_else(|| anyhow!("CodeResources files2 missing <dict>"))?;
    let (files2_body, _) = extract_balanced_dict(plist_xml, after + dict_rel)
        .ok_or_else(|| anyhow!("unbalanced <dict> in CodeResources files2"))?;

    let mut map = BTreeMap::new();
    let mut cur = 0usize;
    while cur < files2_body.len() {
        let Some((raw_path, after_key)) = find_next_tag(files2_body, cur, "key") else {
            break;
        };
        let path_key = xml_unescape(&raw_path);
        if path_key.split('/').any(|p| matches!(p, "" | "." | "..")) {
            bail!("invalid CodeResources path {path_key:?}");
        }

        // Value for each `files2` entry is either `<data>...</data>` (compact hash2) or `<dict>...</dict>`.
        let ws_trimmed = files2_body[after_key..].trim_start();
        let val_start = files2_body.len() - ws_trimmed.len();

        let mut entry = CodeResourcesEntry::default();
        if ws_trimmed.starts_with("<data>") {
            let (b64, next_cur) = find_next_tag(files2_body, val_start, "data")
                .ok_or_else(|| anyhow!("unterminated <data> for {path_key:?}"))?;
            let decoded = base64_decode(&b64)?;
            if decoded.len() == 32 {
                let mut h = [0u8; 32];
                h.copy_from_slice(&decoded);
                entry.hash2 = Some(h);
            }
            cur = next_cur;
        } else if ws_trimmed.starts_with("<dict>") {
            let (inner, next_cur) = extract_balanced_dict(files2_body, val_start)
                .ok_or_else(|| anyhow!("unbalanced <dict> for {path_key:?}"))?;
            let mut icur = 0usize;
            while icur < inner.len() {
                let Some((field, after_field)) = find_next_tag(inner, icur, "key") else {
                    break;
                };
                let frest = inner[after_field..].trim_start();
                let fval_start = inner.len() - frest.len();
                match field.trim() {
                    "hash2" => {
                        let (b64, next_i) = find_next_tag(inner, fval_start, "data")
                            .ok_or_else(|| anyhow!("missing <data> for hash2 of {path_key:?}"))?;
                        let decoded = base64_decode(&b64)?;
                        if decoded.len() == 32 {
                            let mut h = [0u8; 32];
                            h.copy_from_slice(&decoded);
                            entry.hash2 = Some(h);
                        }
                        icur = next_i;
                    }
                    "symlink" => {
                        let (target, next_i) = find_next_tag(inner, fval_start, "string")
                            .ok_or_else(|| anyhow!("missing <string> for symlink {path_key:?}"))?;
                        entry.symlink = Some(xml_unescape(&target));
                        icur = next_i;
                    }
                    "optional" => {
                        if frest.starts_with("<true/>") {
                            entry.optional = true;
                            icur = fval_start + "<true/>".len();
                        } else if frest.starts_with("<false/>") {
                            icur = fval_start + "<false/>".len();
                        } else {
                            icur = fval_start + 1;
                        }
                    }
                    "cdhash" => {
                        let (b64, next_i) = find_next_tag(inner, fval_start, "data")
                            .ok_or_else(|| anyhow!("missing <data> for cdhash of {path_key:?}"))?;
                        let decoded = base64_decode(&b64)?;
                        if !decoded.is_empty() {
                            entry.cdhash = Some(decoded);
                        }
                        icur = next_i;
                    }
                    "requirement" => {
                        let (req, next_i) =
                            find_next_tag(inner, fval_start, "string").ok_or_else(|| {
                                anyhow!("missing <string> for requirement of {path_key:?}")
                            })?;
                        let unescaped = xml_unescape(req.trim());
                        if !unescaped.is_empty() {
                            entry.requirement = Some(unescaped);
                        }
                        icur = next_i;
                    }
                    _ => {
                        // Skip `<data>`, `<string>`, `<true/>`, `<false/>`, `<dict>`, etc.
                        if frest.starts_with("<data>") {
                            icur = find_next_tag(inner, fval_start, "data")
                                .map_or(inner.len(), |(_, n)| n);
                        } else if frest.starts_with("<string>") {
                            icur = find_next_tag(inner, fval_start, "string")
                                .map_or(inner.len(), |(_, n)| n);
                        } else if frest.starts_with("<true/>") {
                            icur = fval_start + "<true/>".len();
                        } else if frest.starts_with("<false/>") {
                            icur = fval_start + "<false/>".len();
                        } else if frest.starts_with("<dict>") {
                            icur = extract_balanced_dict(inner, fval_start)
                                .map_or(inner.len(), |(_, n)| n);
                        } else {
                            icur = fval_start + 1;
                        }
                    }
                }
            }
            cur = next_cur;
        } else {
            break;
        }

        if map.insert(path_key, entry).is_some() {
            bail!("duplicate CodeResources path {raw_path:?}");
        }
    }

    Ok(map)
}

// ============================================================================
// 4. External Signing / Verification Receipt Cache (`CDHash`-keyed)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStatKey {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
    ctime_sec: i64,
    ctime_nsec: i64,
}

#[cfg(unix)]
fn stat_file_key(path: &Path) -> std::io::Result<FileStatKey> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::symlink_metadata(path)?;
    Ok(FileStatKey {
        dev: m.dev(),
        ino: m.ino(),
        size: m.len(),
        mtime_sec: m.mtime(),
        mtime_nsec: m.mtime_nsec(),
        ctime_sec: m.ctime(),
        ctime_nsec: m.ctime_nsec(),
    })
}

#[cfg(not(unix))]
fn stat_file_key(path: &Path) -> std::io::Result<FileStatKey> {
    let m = fs::symlink_metadata(path)?;
    let d = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .unwrap_or_default();
    Ok(FileStatKey {
        dev: 0,
        ino: 0,
        size: m.len(),
        mtime_sec: d.as_secs() as i64,
        mtime_nsec: d.subsec_nanos() as i64,
        ctime_sec: d.as_secs() as i64,
        ctime_nsec: d.subsec_nanos() as i64,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReceiptRecord {
    stat: FileStatKey,
    hash2: [u8; 32],
}

#[derive(Debug, Clone)]
struct VerifyReceipt {
    cdhash_full_hex: String,
    coderesources_sha256_hex: String,
    entries: BTreeMap<String, ReceiptRecord>,
}

/// Resolve the external bundle verification receipt cache directory (strictly outside `.app`).
pub fn verify_receipt_cache_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join("Library/Caches/port-factory/bundle-verify-receipts"))
}

fn load_receipt(cache_dir: &Path, cdhash_hex: &str) -> Option<VerifyReceipt> {
    let p = cache_dir.join(format!("{cdhash_hex}.tsv"));
    let raw = fs::read_to_string(&p).ok()?;
    let mut got_cdhash = None;
    let mut got_cr = None;
    let mut entries = BTreeMap::new();
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("# cdhash=") {
            got_cdhash = Some(rest.trim().to_string());
            continue;
        }
        if let Some(rest) = line.strip_prefix("# coderesources_sha256=") {
            got_cr = Some(rest.trim().to_string());
            continue;
        }
        if line.is_empty() || line.starts_with('#') || line.starts_with("rel_path\t") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 9 {
            return None;
        }
        let rel = cols[0].to_string();
        let dev = cols[1].parse::<u64>().ok()?;
        let ino = cols[2].parse::<u64>().ok()?;
        let size = cols[3].parse::<u64>().ok()?;
        let mtime_sec = cols[4].parse::<i64>().ok()?;
        let mtime_nsec = cols[5].parse::<i64>().ok()?;
        let ctime_sec = cols[6].parse::<i64>().ok()?;
        let ctime_nsec = cols[7].parse::<i64>().ok()?;
        let hash2 = hex_decode_32(cols[8])?;
        entries.insert(
            rel,
            ReceiptRecord {
                stat: FileStatKey {
                    dev,
                    ino,
                    size,
                    mtime_sec,
                    mtime_nsec,
                    ctime_sec,
                    ctime_nsec,
                },
                hash2,
            },
        );
    }
    Some(VerifyReceipt {
        cdhash_full_hex: got_cdhash?,
        coderesources_sha256_hex: got_cr?,
        entries,
    })
}

fn write_receipt(cache_dir: &Path, receipt: &VerifyReceipt) -> Result<()> {
    fs::create_dir_all(cache_dir)
        .with_context(|| format!("creating receipt cache dir {}", cache_dir.display()))?;
    let mut out = String::new();
    use std::fmt::Write as _;
    let _ = writeln!(out, "# port-factory-verify-receipt v2");
    let _ = writeln!(out, "# cdhash={}", receipt.cdhash_full_hex);
    let _ = writeln!(
        out,
        "# coderesources_sha256={}",
        receipt.coderesources_sha256_hex
    );
    let _ = writeln!(
        out,
        "rel_path\tdev\tino\tsize\tmtime_sec\tmtime_nsec\tctime_sec\tctime_nsec\thash2_hex"
    );
    for (rel, rec) in &receipt.entries {
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            rel,
            rec.stat.dev,
            rec.stat.ino,
            rec.stat.size,
            rec.stat.mtime_sec,
            rec.stat.mtime_nsec,
            rec.stat.ctime_sec,
            rec.stat.ctime_nsec,
            hex_encode(&rec.hash2)
        );
    }
    let dst = cache_dir.join(format!("{}.tsv", receipt.cdhash_full_hex));
    let tmp = cache_dir.join(format!(
        "{}.{}.tmp",
        receipt.cdhash_full_hex,
        std::process::id()
    ));
    fs::write(&tmp, out).with_context(|| format!("writing receipt {}", tmp.display()))?;
    fs::rename(&tmp, &dst).with_context(|| format!("committing receipt {}", dst.display()))?;
    Ok(())
}

/// Returns `true` ONLY for bundle metadata paths that Apple's v2 default resource rules
/// intentionally exclude from `CodeResources` `files2` (already verified via Mach-O special
/// slots or outer `codesign --verify --strict --ignore-resources`):
/// `Info.plist` (slot -1), `PkgInfo`, `_CodeSignature/*` (slot -3), `.DS_Store`,
/// `Resources/*.lproj/locversion.plist`, and the bundle's main `MacOS/<CFBundleExecutable>`.
///
/// Nested code directories (`MacOS/` helpers, `Frameworks/`, `PlugIns/`, etc.) are NOT
/// skipped here so every nested Mach-O binary/dylib/framework is explicitly verified against
/// its sealed `requirement`/`cdhash` and unsealed additions/deletions are always caught.
fn is_omitted_bundle_metadata_rel(rel: &str, main_exec_rel: &str) -> bool {
    if rel == main_exec_rel
        || rel == "Info.plist"
        || rel == "PkgInfo"
        || rel == "_CodeSignature"
        || rel.starts_with("_CodeSignature/")
    {
        return true;
    }
    if rel == ".DS_Store" || rel.ends_with("/.DS_Store") {
        return true;
    }
    if rel.starts_with("Resources/") && rel.ends_with(".lproj/locversion.plist") {
        return true;
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiskEntryKind {
    File,
    Symlink,
    NestedCodeDir,
}

/// Use one budget for each independent phase of bundle verification. No
/// phase starts its worker pool until the previous one has joined.
fn verification_threads(jobs: usize) -> Result<usize> {
    let available = std::thread::available_parallelism().map_or(4, |n| n.get());
    let limit = std::env::var_os("PORT_BUNDLE_VERIFY_THREADS");
    verification_width(available, jobs, limit.as_deref())
}

fn verification_width(
    available: usize,
    jobs: usize,
    limit: Option<&std::ffi::OsStr>,
) -> Result<usize> {
    let automatic = available.min(jobs.max(1));
    let Some(raw) = limit else {
        return Ok(automatic);
    };
    let requested = raw
        .to_str()
        .and_then(|s| s.parse::<usize>().ok())
        .context("PORT_BUNDLE_VERIFY_THREADS must be a nonnegative integer")?;
    Ok(if requested == 0 {
        automatic
    } else {
        automatic.min(requested)
    })
}

/// Walk `<App>.app/Contents/` without following symlinks and collect every non-omitted entry
/// keyed by its `Contents/`-relative forward-slash path. Nested code bundle directories present
/// in `files2` (e.g. `Frameworks/Foo.framework`) are recorded as `NestedCodeDir` without
/// descending so their own `codesign --verify --deep --strict -R ...` verifies them recursively.
///
/// On non-native-xattr volumes (`volume_has_native_xattrs == false`, e.g. ExFAT / FAT32 SSDs),
/// macOS stores extended attributes (such as `com.apple.provenance`) in AppleDouble (`._<sibling>`)
/// sidecar files alongside sealed bundle entries. Genuine, unsealed XNU AppleDouble v2 sidecars
/// paired with an existing sibling are validated in parallel and omitted to match Apple's
/// `codesign --verify --deep --strict`; orphan, tampered, symlinked, or native-xattr-volume `._*`
/// files are never omitted and fail verification as unsealed additions.
fn collect_bundle_entries(
    contents_dir: &Path,
    main_exec_rel: &str,
    files2: &BTreeMap<String, CodeResourcesEntry>,
    volume_has_native_xattrs: bool,
) -> Result<BTreeMap<String, DiskEntryKind>> {
    let mut found = BTreeMap::new();
    let mut ad_candidates: Vec<(String, PathBuf)> = Vec::new();
    let mut stack = vec![contents_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .and_then(|rd| rd.collect::<std::io::Result<Vec<_>>>())
            .with_context(|| format!("enumerating bundle directory {}", dir.display()))?;
        let sibling_names: HashSet<OsString> = if volume_has_native_xattrs {
            HashSet::new()
        } else {
            entries.iter().map(|e| e.file_name()).collect()
        };
        for entry in entries {
            let p = entry.path();
            let ft = entry
                .file_type()
                .with_context(|| format!("checking bundle entry {}", p.display()))?;
            // The resource envelope uses UTF-8 paths. On macOS a backslash is a
            // literal filename byte. Replacing it would merge two distinct entries.
            let rel = p
                .strip_prefix(contents_dir)?
                .to_str()
                .with_context(|| format!("non-UTF-8 bundle path {p:?}"))?
                .to_owned();
            if is_omitted_bundle_metadata_rel(&rel, main_exec_rel) {
                if (rel == "_CodeSignature" && ft.is_dir())
                    || (rel != "_CodeSignature" && ft.is_file())
                {
                    continue;
                }
                bail!("unexpected file type for bundle metadata {rel:?}");
            }
            if ft.is_symlink() {
                found.insert(rel, DiskEntryKind::Symlink);
            } else if ft.is_dir() {
                if files2
                    .get(&rel)
                    .is_some_and(CodeResourcesEntry::is_nested_code)
                {
                    found.insert(rel, DiskEntryKind::NestedCodeDir);
                } else {
                    stack.push(p);
                }
            } else if ft.is_file() {
                if !volume_has_native_xattrs
                    && !files2.contains_key(&rel)
                    && appledouble_sibling_name(&entry.file_name())
                        .is_some_and(|sib| sibling_names.contains(&sib))
                {
                    ad_candidates.push((rel, p));
                    continue;
                }
                found.insert(rel, DiskEntryKind::File);
            } else {
                bail!("unsupported resource type in signed bundle at {rel:?}");
            }
        }
    }

    if !ad_candidates.is_empty() {
        let threads = verification_threads(ad_candidates.len())?;
        let next_idx = AtomicUsize::new(0);
        let rejected: Mutex<Vec<String>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some((rel, full_path)) = ad_candidates.get(i) else {
                        break;
                    };
                    if !is_valid_macos_appledouble_file(full_path) {
                        rejected.lock().unwrap().push(rel.clone());
                    }
                });
            }
        });
        for rel in rejected.into_inner().unwrap() {
            found.insert(rel, DiskEntryKind::File);
        }
    }

    Ok(found)
}

fn resolve_bundle_executable(app_path: &Path) -> Result<(String, PathBuf)> {
    let plist_path = app_path.join("Contents/Info.plist");
    let plist_xml = fs::read_to_string(&plist_path)
        .with_context(|| format!("reading {}", plist_path.display()))?;
    let exec_name = extract_plist_string(&plist_xml, "CFBundleExecutable")
        .ok_or_else(|| anyhow!("missing CFBundleExecutable in {}", plist_path.display()))?;
    let rel = format!("MacOS/{exec_name}");
    let full = app_path.join("Contents/MacOS").join(exec_name);
    Ok((rel, full))
}

/// Verify all nested code objects sealed in `files2` in parallel via Apple's
/// `codesign --verify --deep --strict -R <sealed_requirement_or_cdhash>`.
///
/// This validates both each nested Mach-O/bundle's own code signature AND that it satisfies
/// the enclosing `.app`'s sealed requirement/cdhash (catching byte tampering, replacement with
/// unsigned files, AND ad-hoc re-signing by an attacker).
#[cfg(target_os = "macos")]
fn verify_nested_code_objects(
    nested_jobs: &[(String, PathBuf, CodeResourcesEntry)],
) -> Result<Vec<String>> {
    if nested_jobs.is_empty() {
        return Ok(Vec::new());
    }
    let threads = verification_threads(nested_jobs.len())?;
    let next_idx = AtomicUsize::new(0);
    let failures: Mutex<Vec<String>> = Mutex::new(Vec::new());

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next_idx.fetch_add(1, Ordering::Relaxed);
                let Some((rel, full_path, entry)) = nested_jobs.get(i) else {
                    break;
                };
                let req_expr = if let Some(ref req) = entry.requirement {
                    format!("={req}")
                } else if let Some(ref cdh) = entry.cdhash {
                    format!("=cdhash H\"{}\"", hex_encode(cdh))
                } else {
                    failures.lock().unwrap().push(format!(
                        "{rel} (missing both requirement and cdhash in CodeResources)"
                    ));
                    continue;
                };
                match Command::new("codesign")
                    .args(["--verify", "--deep", "--strict", "-R", &req_expr])
                    .arg(full_path)
                    .output()
                {
                    Ok(out) if out.status.success() => {}
                    Ok(out) => {
                        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        failures
                            .lock()
                            .unwrap()
                            .push(format!("{rel} ({err})"));
                    }
                    Err(e) => {
                        failures
                            .lock()
                            .unwrap()
                            .push(format!("{rel} (could not invoke codesign: {e})"));
                    }
                }
            });
        }
    });

    let mut fails = failures.into_inner().unwrap();
    fails.sort();
    Ok(fails)
}

#[cfg(not(target_os = "macos"))]
fn verify_nested_code_objects(
    _nested_jobs: &[(String, PathBuf, CodeResourcesEntry)],
) -> Result<Vec<String>> {
    Ok(Vec::new())
}

/// Record an external verification receipt immediately after `codesign --force --sign - <App>.app`
/// has sealed `Contents/_CodeSignature/CodeResources`, so a subsequent `bundle-verify` on the
/// unchanged payload does not have to re-hash 100+ GiB of read-only game assets.
///
/// Performs a fast sanity check (`codesign --verify --strict --ignore-resources`, all nested
/// Mach-O signatures + sealed requirements, and `CodeDirectory` slot `-3` vs `SHA256(CodeResources)`)
/// before recording the receipt.
pub fn record_bundle_signing_receipt(app_path: &Path) -> Result<Option<String>> {
    let cache_dir = verify_receipt_cache_dir();
    record_bundle_signing_receipt_in(app_path, cache_dir.as_deref())
}

/// Like [`record_bundle_signing_receipt`], writing the receipt into an explicit cache directory.
pub fn record_bundle_signing_receipt_in(
    app_path: &Path,
    cache_dir: Option<&Path>,
) -> Result<Option<String>> {
    let Some(cache_dir) = cache_dir else {
        return Ok(None);
    };
    #[cfg(target_os = "macos")]
    {
        let shallow = Command::new("codesign")
            .args(["--verify", "--strict", "--ignore-resources"])
            .arg(app_path)
            .output()
            .context("running codesign --verify --strict --ignore-resources")?;
        if !shallow.status.success() {
            bail!(
                "codesign shallow verify failed right after signing: {}",
                String::from_utf8_lossy(&shallow.stderr).trim()
            );
        }
    }

    let (_main_exec_rel, exec_path) = resolve_bundle_executable(app_path)?;
    let cd = read_macho_code_directory_info(&exec_path)?;
    let cr_path = app_path.join("Contents/_CodeSignature/CodeResources");
    let cr_bytes = fs::read(&cr_path)
        .with_context(|| format!("reading {}", cr_path.display()))?;
    let cr_sha = sha256_bytes(&cr_bytes);
    if cr_sha != cd.resource_dir_sha256 {
        bail!("CodeResources SHA-256 does not match Mach-O CodeDirectory slot -3");
    }

    let cr_xml = std::str::from_utf8(&cr_bytes).context("non-UTF-8 CodeResources")?;
    let files2 = parse_code_resources_files2(cr_xml)?;
    let contents_dir = app_path.join("Contents");

    let nested_jobs: Vec<(String, PathBuf, CodeResourcesEntry)> = files2
        .iter()
        .filter(|(_, item)| item.is_nested_code())
        .map(|(rel, item)| (rel.clone(), contents_dir.join(rel), item.clone()))
        .collect();
    let nested_failures = verify_nested_code_objects(&nested_jobs)?;
    if !nested_failures.is_empty() {
        bail!(
            "nested code signature verification failed right after signing: {}",
            nested_failures.join("; ")
        );
    }

    let mut entries = BTreeMap::new();
    for (rel, item) in &files2 {
        if !rel.starts_with("Resources/Game/") {
            continue;
        }
        if let Some(hash2) = item.hash2 {
            let full = contents_dir.join(rel);
            if let Ok(stat) = stat_file_key(&full) {
                entries.insert(rel.clone(), ReceiptRecord { stat, hash2 });
            }
        }
    }

    let receipt = VerifyReceipt {
        cdhash_full_hex: cd.cdhash_full_hex.clone(),
        coderesources_sha256_hex: hex_encode(&cr_sha),
        entries,
    };
    write_receipt(&cache_dir, &receipt)?;
    Ok(Some(cd.cdhash_full_hex))
}

/// Outcome of fast, honest macOS bundle code-signature verification.
#[derive(Debug, Clone)]
pub struct FastCodesignVerifyResult {
    pub passed: bool,
    pub detail: String,
    pub cdhash_short: Option<String>,
    pub hashed_files: usize,
    pub hashed_bytes: u64,
    pub receipt_verified_files: usize,
    pub receipt_verified_bytes: u64,
    pub elapsed_secs: f64,
}

/// Verify a macOS `.app` bundle's code signature honestly and quickly.
///
/// - When `full_rehash == false`, unchanged `Resources/Game/` files matching an external
///   `(cdhash, coderesources_sha256, dev, ino, size, mtime)` receipt avoid redundant hashing
///   while all Mach-O binaries, `Info.plist`, `CodeResources` slot `-3`, complete file tree,
///   and non-`Game/` files are verified fresh every time.
/// - When `full_rehash == true`, or whenever any file lacks a matching receipt or has changed
///   `dev`/`ino`/`size`/`mtime`, every sealed file is hashed byte-for-byte in parallel across
///   all CPU cores and checked against `CodeResources` `files2`.
pub fn verify_bundle_codesign_fast(
    app_path: &Path,
    full_rehash: bool,
) -> Result<FastCodesignVerifyResult> {
    let cache_dir = verify_receipt_cache_dir();
    verify_bundle_codesign_fast_in(app_path, full_rehash, cache_dir.as_deref())
}

/// Like [`verify_bundle_codesign_fast`], using an explicit receipt cache directory (safe for
/// concurrent isolated tests without mutating process-global env vars).
pub fn verify_bundle_codesign_fast_in(
    app_path: &Path,
    full_rehash: bool,
    cache_dir: Option<&Path>,
) -> Result<FastCodesignVerifyResult> {
    let volume_has_native_xattrs = volume_supports_native_xattrs(&app_path.join("Contents"));
    verify_bundle_codesign_fast_with_xattr_mode(
        app_path,
        full_rehash,
        cache_dir,
        volume_has_native_xattrs,
    )
}

fn verify_bundle_codesign_fast_with_xattr_mode(
    app_path: &Path,
    full_rehash: bool,
    cache_dir: Option<&Path>,
    volume_has_native_xattrs: bool,
) -> Result<FastCodesignVerifyResult> {
    let t0 = Instant::now();

    // Step 1: Verify the main `CFBundleExecutable`, Info.plist (slot -1), requirements,
    // and strict outer bundle structure via Apple's `codesign`. Note that `--ignore-resources`
    // also skips nested-code validation in Apple's `StaticCode`, so Step 3b explicitly verifies
    // every nested Mach-O helper/dylib/framework against its sealed `requirement`/`cdhash`.
    let shallow = Command::new("codesign")
        .args(["--verify", "--strict", "--ignore-resources"])
        .arg(app_path)
        .output()
        .context("invoking codesign --verify --strict --ignore-resources")?;
    if !shallow.status.success() {
        return Ok(FastCodesignVerifyResult {
            passed: false,
            detail: format!(
                "codesign verify failed: {}",
                String::from_utf8_lossy(&shallow.stderr).trim()
            ),
            cdhash_short: None,
            hashed_files: 0,
            hashed_bytes: 0,
            receipt_verified_files: 0,
            receipt_verified_bytes: 0,
            elapsed_secs: t0.elapsed().as_secs_f64(),
        });
    }

    // Step 2: Cryptographically bind `Contents/_CodeSignature/CodeResources` to the signed
    // Mach-O `CodeDirectory` special slot `-3` (`CSSLOT_RESOURCEDIR`).
    let (main_exec_rel, exec_path) = match resolve_bundle_executable(app_path) {
        Ok(p) => p,
        Err(e) => {
            return Ok(FastCodesignVerifyResult {
                passed: false,
                detail: format!("codesign verify failed: {e}"),
                cdhash_short: None,
                hashed_files: 0,
                hashed_bytes: 0,
                receipt_verified_files: 0,
                receipt_verified_bytes: 0,
                elapsed_secs: t0.elapsed().as_secs_f64(),
            });
        }
    };
    let cd = match read_macho_code_directory_info(&exec_path) {
        Ok(info) => info,
        Err(_) => {
            // Unexpected signature format (e.g. SHA-1-only legacy binary): fall back honestly
            // to Apple's full `codesign --verify --deep --strict`.
            return fallback_apple_codesign_verify(app_path, t0);
        }
    };
    let cdhash_short = cd.cdhash_full_hex.chars().take(12).collect::<String>();

    let cr_path = app_path.join("Contents/_CodeSignature/CodeResources");
    let Ok(cr_bytes) = fs::read(&cr_path) else {
        return Ok(FastCodesignVerifyResult {
            passed: false,
            detail: "codesign verify failed: missing Contents/_CodeSignature/CodeResources"
                .to_string(),
            cdhash_short: Some(cdhash_short),
            hashed_files: 0,
            hashed_bytes: 0,
            receipt_verified_files: 0,
            receipt_verified_bytes: 0,
            elapsed_secs: t0.elapsed().as_secs_f64(),
        });
    };
    let cr_sha = sha256_bytes(&cr_bytes);
    if cr_sha != cd.resource_dir_sha256 {
        return Ok(FastCodesignVerifyResult {
            passed: false,
            detail: "codesign verify failed: Contents/_CodeSignature/CodeResources SHA-256 does not match Mach-O CodeDirectory slot -3".to_string(),
            cdhash_short: Some(cdhash_short),
            hashed_files: 0,
            hashed_bytes: 0,
            receipt_verified_files: 0,
            receipt_verified_bytes: 0,
            elapsed_secs: t0.elapsed().as_secs_f64(),
        });
    }
    let cr_sha_hex = hex_encode(&cr_sha);

    let Ok(cr_xml) = std::str::from_utf8(&cr_bytes) else {
        return fallback_apple_codesign_verify(app_path, t0);
    };
    let files2 = match parse_code_resources_files2(cr_xml) {
        Ok(m) => m,
        Err(_) => return fallback_apple_codesign_verify(app_path, t0),
    };

    // Step 3: Walk `Contents/` (including `MacOS/` helpers and `Frameworks/`) and verify the
    // exact set of files, symlinks, and nested code objects against `files2`.
    let contents_dir = app_path.join("Contents");
    let disk_entries =
        collect_bundle_entries(&contents_dir, &main_exec_rel, &files2, volume_has_native_xattrs)?;

    let mut unsealed_added = Vec::new();
    let mut bad_symlinks = Vec::new();
    let mut nested_code_jobs: Vec<(String, PathBuf, CodeResourcesEntry)> = Vec::new();
    for (rel, &kind) in &disk_entries {
        let Some(sealed) = files2.get(rel) else {
            unsealed_added.push(rel.clone());
            continue;
        };
        match kind {
            DiskEntryKind::Symlink => {
                let raw_target = fs::read_link(contents_dir.join(rel))
                    .with_context(|| format!("reading signed symlink {rel:?}"))?;
                if sealed.symlink.as_deref().map(std::ffi::OsStr::new) != Some(raw_target.as_os_str())
                {
                    bad_symlinks.push(format!(
                        "{rel} (expected {:?}, got {:?})",
                        sealed.symlink, raw_target
                    ));
                }
            }
            DiskEntryKind::NestedCodeDir => {
                nested_code_jobs.push((rel.clone(), contents_dir.join(rel), sealed.clone()));
            }
            DiskEntryKind::File => {
                if sealed.is_nested_code() {
                    nested_code_jobs.push((rel.clone(), contents_dir.join(rel), sealed.clone()));
                } else if sealed.hash2.is_none() {
                    bad_symlinks.push(format!("{rel} (expected symlink, found regular file)"));
                }
            }
        }
    }
    if !unsealed_added.is_empty() {
        return Ok(FastCodesignVerifyResult {
            passed: false,
            detail: format!(
                "codesign verify failed: {} unsealed file(s) added: {}",
                unsealed_added.len(),
                unsealed_added
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            cdhash_short: Some(cdhash_short),
            hashed_files: 0,
            hashed_bytes: 0,
            receipt_verified_files: 0,
            receipt_verified_bytes: 0,
            elapsed_secs: t0.elapsed().as_secs_f64(),
        });
    }
    if !bad_symlinks.is_empty() {
        return Ok(FastCodesignVerifyResult {
            passed: false,
            detail: format!(
                "codesign verify failed: sealed symlink mismatch: {}",
                bad_symlinks
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            cdhash_short: Some(cdhash_short),
            hashed_files: 0,
            hashed_bytes: 0,
            receipt_verified_files: 0,
            receipt_verified_bytes: 0,
            elapsed_secs: t0.elapsed().as_secs_f64(),
        });
    }

    let disk_keys: BTreeSet<&str> = disk_entries.keys().map(String::as_str).collect();
    let mut missing_sealed = Vec::new();
    for (rel, entry) in &files2 {
        if is_omitted_bundle_metadata_rel(rel, &main_exec_rel) {
            continue;
        }
        if !entry.optional && !disk_keys.contains(rel.as_str()) {
            missing_sealed.push(rel.clone());
        }
    }
    if !missing_sealed.is_empty() {
        return Ok(FastCodesignVerifyResult {
            passed: false,
            detail: format!(
                "codesign verify failed: {} sealed resource(s) missing: {}",
                missing_sealed.len(),
                missing_sealed
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            cdhash_short: Some(cdhash_short),
            hashed_files: 0,
            hashed_bytes: 0,
            receipt_verified_files: 0,
            receipt_verified_bytes: 0,
            elapsed_secs: t0.elapsed().as_secs_f64(),
        });
    }

    // Step 3b: Verify EVERY nested code object (helpers under `MacOS/`, dylibs/frameworks under
    // `Frameworks/`, etc.) fresh against its own code signature AND its sealed requirement/cdhash.
    let nested_verified = nested_code_jobs.len();
    let nested_failures = verify_nested_code_objects(&nested_code_jobs)?;
    if !nested_failures.is_empty() {
        return Ok(FastCodesignVerifyResult {
            passed: false,
            detail: format!(
                "codesign verify failed: {} nested code signature(s) invalid: {}",
                nested_failures.len(),
                nested_failures
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            cdhash_short: Some(cdhash_short),
            hashed_files: 0,
            hashed_bytes: 0,
            receipt_verified_files: 0,
            receipt_verified_bytes: 0,
            elapsed_secs: t0.elapsed().as_secs_f64(),
        });
    }

    // Step 4: Partition regular files into:
    //   - `receipt_verified` (only `Resources/Game/*` when `!full_rehash` and `(cdhash, cr_sha, dev, ino, size, mtime, hash2)` all match)
    //   - `to_hash` (all non-`Game/` files ALWAYS, plus any uncached/changed/full-rehash `Game/` file)
    let active_receipt = if !full_rehash {
        cache_dir
            .and_then(|d| load_receipt(d, &cd.cdhash_full_hex))
            .filter(|r| {
                r.cdhash_full_hex == cd.cdhash_full_hex
                    && r.coderesources_sha256_hex == cr_sha_hex
            })
    } else {
        None
    };

    struct HashJob {
        rel: String,
        full_path: PathBuf,
        expected: [u8; 32],
        stat: Option<FileStatKey>,
        size: u64,
    }

    let mut to_hash: Vec<HashJob> = Vec::new();
    let mut receipt_verified_files = 0usize;
    let mut receipt_verified_bytes = 0u64;
    let mut game_receipt_entries: BTreeMap<String, ReceiptRecord> = BTreeMap::new();

    for (rel, &kind) in &disk_entries {
        if kind != DiskEntryKind::File {
            continue;
        }
        let Some(sealed) = files2.get(rel) else {
            continue;
        };
        if sealed.is_nested_code() {
            continue;
        }
        let Some(expected) = sealed.hash2 else {
            continue;
        };
        let full_path = contents_dir.join(rel);
        let stat = stat_file_key(&full_path).ok();
        let size = stat.as_ref().map_or(0, |s| s.size);

        let is_game_payload = rel.starts_with("Resources/Game/");
        if is_game_payload && !full_rehash {
            if let (Some(ref receipt), Some(ref cur_stat)) = (&active_receipt, &stat) {
                if let Some(rec) = receipt.entries.get(rel) {
                    if rec.stat == *cur_stat && rec.hash2 == expected {
                        receipt_verified_files += 1;
                        receipt_verified_bytes = receipt_verified_bytes.saturating_add(size);
                        game_receipt_entries.insert(rel.clone(), rec.clone());
                        continue;
                    }
                }
            }
        }

        to_hash.push(HashJob {
            rel: rel.clone(),
            full_path,
            expected,
            stat,
            size,
        });
    }

    // Sort largest files first for optimal parallel load balancing across worker threads.
    to_hash.sort_by(|a, b| b.size.cmp(&a.size));

    let hashed_files = to_hash.len();
    let hashed_bytes: u64 = to_hash.iter().map(|j| j.size).sum();

    // Step 5: Hash every remaining resource within the requested worker budget.
    let threads = verification_threads(to_hash.len())?;
    let next_idx = AtomicUsize::new(0);
    let mismatches: Mutex<Vec<String>> = Mutex::new(Vec::new());

    if !to_hash.is_empty() {
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = to_hash.get(i) else {
                        break;
                    };
                    match sha256_file(&job.full_path) {
                        Ok(got) if got == job.expected => {}
                        Ok(_) => {
                            mismatches
                                .lock()
                                .unwrap()
                                .push(format!("{} (SHA-256 mismatch)", job.rel));
                        }
                        Err(e) => {
                            mismatches
                                .lock()
                                .unwrap()
                                .push(format!("{} (read error: {e})", job.rel));
                        }
                    }
                });
            }
        });
    }

    let mut mismatches = mismatches.into_inner().unwrap();
    mismatches.sort();
    let elapsed = t0.elapsed().as_secs_f64();

    if !mismatches.is_empty() {
        return Ok(FastCodesignVerifyResult {
            passed: false,
            detail: format!(
                "codesign verify failed: {} sealed resource(s) modified/unreadable: {}",
                mismatches.len(),
                mismatches
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            cdhash_short: Some(cdhash_short),
            hashed_files,
            hashed_bytes,
            receipt_verified_files,
            receipt_verified_bytes,
            elapsed_secs: elapsed,
        });
    }

    // All files verified! Update/save external receipt with every verified `Resources/Game/` file
    // so repeated `bundle-verify` / `bundle-export` runs on the unchanged bundle stay instant.
    if let Some(cdir) = cache_dir {
        for job in &to_hash {
            if job.rel.starts_with("Resources/Game/") {
                if let Some(ref st) = job.stat {
                    game_receipt_entries.insert(
                        job.rel.clone(),
                        ReceiptRecord {
                            stat: st.clone(),
                            hash2: job.expected,
                        },
                    );
                }
            }
        }
        if !game_receipt_entries.is_empty() {
            let _ = write_receipt(
                cdir,
                &VerifyReceipt {
                    cdhash_full_hex: cd.cdhash_full_hex,
                    coderesources_sha256_hex: cr_sha_hex,
                    entries: game_receipt_entries,
                },
            );
        }
    }

    let detail = if receipt_verified_files > 0 {
        format!(
            "codesign --verify --strict --ignore-resources OK + {nested_verified} nested code signature(s) OK + CodeResources slot-3 OK; hashed {hashed_files} file(s) ({:.2} MiB) + {receipt_verified_files} Game/ file(s) ({:.2} GiB) unchanged since CDHash {cdhash_short} receipt ({elapsed:.2}s; pass --full to re-hash)",
            hashed_bytes as f64 / (1024.0 * 1024.0),
            receipt_verified_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        )
    } else {
        let size_desc = if hashed_bytes >= 1024 * 1024 * 1024 {
            format!("{:.2} GiB", hashed_bytes as f64 / (1024.0 * 1024.0 * 1024.0))
        } else {
            format!("{:.2} MiB", hashed_bytes as f64 / (1024.0 * 1024.0))
        };
        format!(
            "codesign --verify --strict --ignore-resources OK + {nested_verified} nested code signature(s) OK + CodeResources slot-3 OK + parallel SHA-256 verified {hashed_files} sealed file(s) ({size_desc}) in {elapsed:.2}s ({threads} thread(s))"
        )
    };

    Ok(FastCodesignVerifyResult {
        passed: true,
        detail,
        cdhash_short: Some(cdhash_short),
        hashed_files,
        hashed_bytes,
        receipt_verified_files,
        receipt_verified_bytes,
        elapsed_secs: elapsed,
    })
}

fn fallback_apple_codesign_verify(app_path: &Path, t0: Instant) -> Result<FastCodesignVerifyResult> {
    let out = codesign_verify_deep_strict(app_path)?;
    let elapsed = t0.elapsed().as_secs_f64();
    if out.status.success() {
        Ok(FastCodesignVerifyResult {
            passed: true,
            detail: format!("codesign --verify --deep --strict OK ({elapsed:.2}s)"),
            cdhash_short: None,
            hashed_files: 0,
            hashed_bytes: 0,
            receipt_verified_files: 0,
            receipt_verified_bytes: 0,
            elapsed_secs: elapsed,
        })
    } else {
        Ok(FastCodesignVerifyResult {
            passed: false,
            detail: format!(
                "codesign verify failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            cdhash_short: None,
            hashed_files: 0,
            hashed_bytes: 0,
            receipt_verified_files: 0,
            receipt_verified_bytes: 0,
            elapsed_secs: elapsed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_common::{codesign_ad_hoc, codesign_ad_hoc_checked, TempDirGuard};

    #[test]
    fn sealed_paths_preserve_spaces_and_reject_ambiguous_keys() {
        let parse = |first: &str, second: &str| {
            parse_code_resources_files2(&format!(
                "<key>files2</key><dict><key>{first}</key><dict></dict>\
                 <key>{second}</key><dict></dict></dict>"
            ))
        };
        let rows = parse("Resources/a", "Resources/a ").unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.contains_key("Resources/a "));
        for path in ["", "/absolute", "a/../b", "a/./b", "a//b", "a/", "a"] {
            assert!(parse("a", path).is_err(), "{path:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn bundle_walk_keeps_literal_names_and_rejects_unreadable_or_special_entries() {
        let root = TempDirGuard::create_unique("bundle-walk").unwrap();
        let contents = root.path().join("Contents");
        let resources = contents.join("Resources");
        let list = || collect_bundle_entries(&contents, "MacOS/Example", &BTreeMap::new(), true);
        assert!(list().is_err());
        fs::create_dir_all(&resources).unwrap();
        fs::write(resources.join("game.toml"), b"sealed").unwrap();
        fs::write(contents.join(r"Resources\game.toml"), b"unlisted").unwrap();
        let files = list().unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.contains_key(r"Resources\game.toml"));
        assert!(files.contains_key("Resources/game.toml"));

        let finder = resources.join(".DS_Store");
        fs::create_dir(&finder).unwrap();
        fs::write(finder.join("extra"), b"unlisted").unwrap();
        assert!(list().is_err());
        fs::remove_file(finder.join("extra")).unwrap();
        fs::remove_dir(&finder).unwrap();
        fs::write(&finder, b"metadata").unwrap();
        assert_eq!(list().unwrap(), files);

        // No attempt to open a socket, FIFO or device for hashing.
        let pipe = resources.join("extra.pipe");
        assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let err = list().unwrap_err();
        assert!(err.to_string().contains("extra.pipe"), "{err}");
    }

    #[test]
    fn verification_width_caps_every_phase_without_increasing_the_default() {
        let width = |cores, jobs, value: &str| {
            verification_width(cores, jobs, Some(std::ffi::OsStr::new(value)))
        };
        assert_eq!(verification_width(32, 17, None).unwrap(), 17);
        assert_eq!(width(32, 17, "0").unwrap(), 17);
        assert_eq!(width(32, 17, "2").unwrap(), 2);
        assert_eq!(width(32, 5000, "1").unwrap(), 1);
        assert_eq!(width(32, 1, "32").unwrap(), 1);
        assert_eq!(width(2, 17, "100000000").unwrap(), 2);
        assert_eq!(width(4, 0, "2").unwrap(), 1);
        for value in ["", "-1", " 5", "2.5", "18446744073709551616"] {
            assert!(width(4, 17, value).is_err(), "{value:?}");
        }
    }

    #[test]
    fn sha256_matches_standard_test_vectors() {
        assert_eq!(
            hex_encode(&sha256_bytes(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_encode(&sha256_bytes(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn parses_code_resources_files2_hashes_symlinks_and_xml_entities() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>files2</key>
  <dict>
    <key>Resources/Game/a &amp; b.bin</key>
    <dict>
      <key>hash2</key>
      <data>
      ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=
      </data>
    </dict>
    <key>Resources/Game/link.bin</key>
    <dict>
      <key>symlink</key>
      <string>a &amp; b.bin</string>
    </dict>
    <key>Resources/en.lproj/InfoPlist.strings</key>
    <dict>
      <key>hash2</key>
      <data>47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=</data>
      <key>optional</key>
      <true/>
    </dict>
  </dict>
</dict>
</plist>"#;
        let map = parse_code_resources_files2(xml).unwrap();
        assert_eq!(map.len(), 3);
        let ab = map.get("Resources/Game/a & b.bin").unwrap();
        assert_eq!(
            ab.hash2.map(|h| hex_encode(&h)).as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert!(!ab.optional);

        let sym = map.get("Resources/Game/link.bin").unwrap();
        assert_eq!(sym.symlink.as_deref(), Some("a & b.bin"));
        assert!(sym.hash2.is_none());

        let opt = map.get("Resources/en.lproj/InfoPlist.strings").unwrap();
        assert!(opt.optional);
        assert_eq!(
            opt.hash2.map(|h| hex_encode(&h)).as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fast_codesign_verify_uses_external_receipt_and_catches_all_tampering() {
        let root = TempDirGuard::create_unique("port-factory-codesign-fast").unwrap();
        let receipt_cache = root.path().join("receipts");
        fs::create_dir_all(&receipt_cache).unwrap();

        let app_dir = root.path().join("SignFast.app");
        let contents = app_dir.join("Contents");
        let macos = contents.join("MacOS");
        let frameworks = contents.join("Frameworks");
        let resources = contents.join("Resources");
        let game_dir = resources.join("Game");
        fs::create_dir_all(&macos).unwrap();
        fs::create_dir_all(&frameworks).unwrap();
        fs::create_dir_all(&game_dir).unwrap();

        fs::write(
            contents.join("Info.plist"),
            crate::steam_library::generate_info_plist("SignFast", "SignFast", "1"),
        )
        .unwrap();
        fs::write(resources.join("game.toml"), "[app]\nid = \"signfast\"\n").unwrap();
        fs::write(game_dir.join("asset1.bin"), vec![0x42u8; 64 * 1024]).unwrap();
        fs::write(game_dir.join("asset2.bin"), vec![0x99u8; 32 * 1024]).unwrap();
        std::os::unix::fs::symlink("asset1.bin", game_dir.join("alias.bin")).unwrap();

        let stub_rs = root.path().join("stub.rs");
        fs::write(&stub_rs, "fn main() {}\n").unwrap();
        let exe = macos.join("SignFast");
        let helper = macos.join("port-runner");
        let st = Command::new("rustc")
            .args([
                "--edition=2021",
                &stub_rs.to_string_lossy(),
                "-o",
                &exe.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
        fs::copy(&exe, &helper).unwrap();

        let dylib_rs = root.path().join("nested_dylib.rs");
        fs::write(
            &dylib_rs,
            "#[no_mangle]\npub extern \"C\" fn helper_fn() -> u32 { 7 }\n",
        )
        .unwrap();
        let dylib = frameworks.join("libnested.dylib");
        let st_dy = Command::new("rustc")
            .args([
                "--edition=2021",
                "--crate-type",
                "cdylib",
                &dylib_rs.to_string_lossy(),
                "-o",
                &dylib.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            st_dy.status.success(),
            "{}",
            String::from_utf8_lossy(&st_dy.stderr)
        );

        // Sign nested helper and dylib first, then the `.app` bundle ONCE (never double-signing `CFBundleExecutable`).
        codesign_ad_hoc(&dylib);
        codesign_ad_hoc(&helper);
        codesign_ad_hoc_checked(&app_dir).unwrap();

        // Record external signing receipt and ensure Apple's own `codesign --verify --deep --strict` still passes.
        let cdhash = record_bundle_signing_receipt_in(&app_dir, Some(&receipt_cache))
            .unwrap()
            .expect("receipt cdhash");
        assert_eq!(cdhash.len(), 64);
        assert!(receipt_cache.join(format!("{cdhash}.tsv")).is_file());
        let apple_verify = codesign_verify_deep_strict(&app_dir).unwrap();
        assert!(
            apple_verify.status.success(),
            "Apple codesign --verify failed: {}",
            String::from_utf8_lossy(&apple_verify.stderr)
        );

        // 1. Default fast verify hits the receipt for `Resources/Game/*` (zero redundant payload hashes)
        //    while verifying both nested Mach-O signatures and hashing non-Game files (`game.toml`).
        let fast = verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(fast.passed, "fast verify failed: {}", fast.detail);
        assert_eq!(fast.receipt_verified_files, 2);
        assert_eq!(fast.hashed_files, 1); // game.toml
        assert!(fast.detail.contains("2 nested code signature(s) OK"), "{}", fast.detail);
        assert!(fast.detail.contains("pass --full to re-hash"));

        // 2. Explicit `full_rehash = true` bypasses the receipt and hashes all 3 regular sealed files in parallel.
        let full = verify_bundle_codesign_fast_in(&app_dir, true, Some(&receipt_cache)).unwrap();
        assert!(full.passed, "full verify failed: {}", full.detail);
        assert_eq!(full.receipt_verified_files, 0);
        assert_eq!(full.hashed_files, 3);
        assert!(full.detail.contains("2 nested code signature(s) OK"), "{}", full.detail);
        assert!(full.detail.contains("parallel SHA-256 verified 3 sealed file(s)"));

        // 3. Tamper with a `Game/` payload file IN PLACE with the EXACT same byte length AND
        //    restore its original `mtime`: `ctime` still advances so the receipt MUST invalidate
        //    and default verify MUST re-hash and FAIL!
        let asset1_path = game_dir.join("asset1.bin");
        let orig_asset1 = fs::read(&asset1_path).unwrap();
        let orig_mtime = fs::metadata(&asset1_path).unwrap().modified().unwrap();
        let mut tampered = orig_asset1.clone();
        tampered[0] ^= 0xFF;
        // Brief pause guarantees distinct nanosecond ctime even on coarse clocks, then overwrite
        // in place (same inode & byte length) and restore the original mtime.
        std::thread::sleep(std::time::Duration::from_millis(5));
        {
            use std::io::Write;
            let mut f = fs::OpenOptions::new()
                .write(true)
                .open(&asset1_path)
                .unwrap();
            f.write_all(&tampered).unwrap();
            f.sync_all().unwrap();
            f.set_modified(orig_mtime).unwrap();
        }
        let res_tamper = verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(
            !res_tamper.passed,
            "equal-length in-place overwrite with restored mtime must fail verification via ctime invalidation"
        );
        assert!(res_tamper.detail.contains("asset1.bin"), "{}", res_tamper.detail);
        fs::write(&asset1_path, &orig_asset1).unwrap();

        // 4. Inject an extra unsealed file in Resources/Game: MUST FAIL!
        let extra = game_dir.join("injected.txt");
        fs::write(&extra, b"UNSEALED").unwrap();
        let res_added = verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(!res_added.passed, "unsealed file must fail verification");
        assert!(res_added.detail.contains("unsealed"), "{}", res_added.detail);
        fs::remove_file(&extra).unwrap();

        // 5. Delete a sealed file: MUST FAIL!
        let orig_asset2 = fs::read(game_dir.join("asset2.bin")).unwrap();
        fs::remove_file(game_dir.join("asset2.bin")).unwrap();
        let res_missing = verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(!res_missing.passed, "missing sealed file must fail verification");
        assert!(res_missing.detail.contains("missing"), "{}", res_missing.detail);
        fs::write(game_dir.join("asset2.bin"), &orig_asset2).unwrap();

        // 6. Tamper with `game.toml` (non-Game file is always hashed): MUST FAIL!
        let orig_toml = fs::read(resources.join("game.toml")).unwrap();
        fs::write(resources.join("game.toml"), b"[app]\nid = \"tampered\"\n").unwrap();
        let res_toml = verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(!res_toml.passed, "tampered game.toml must fail verification");
        assert!(res_toml.detail.contains("game.toml"), "{}", res_toml.detail);
        fs::write(resources.join("game.toml"), &orig_toml).unwrap();

        // 7. Tamper with `CodeResources` itself: slot -3 check MUST FAIL!
        let cr_path = contents.join("_CodeSignature/CodeResources");
        let orig_cr = fs::read(&cr_path).unwrap();
        let mut bad_cr = orig_cr.clone();
        bad_cr.extend_from_slice(b"\n<!-- tampered -->\n");
        fs::write(&cr_path, &bad_cr).unwrap();
        let res_cr = verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(!res_cr.passed, "tampered CodeResources must fail slot -3 check");
        assert!(res_cr.detail.contains("slot -3"), "{}", res_cr.detail);
        fs::write(&cr_path, &orig_cr).unwrap();

        // 8. Tamper with a nested helper Mach-O (`Contents/MacOS/port-runner`): MUST FAIL in BOTH
        //    default and `--full` modes!
        let orig_helper = fs::read(&helper).unwrap();
        let mut bad_helper = orig_helper.clone();
        let mid = bad_helper.len() / 2;
        bad_helper[mid] ^= 0xFF;
        fs::write(&helper, &bad_helper).unwrap();
        for full_flag in [false, true] {
            let res_helper =
                verify_bundle_codesign_fast_in(&app_dir, full_flag, Some(&receipt_cache)).unwrap();
            assert!(
                !res_helper.passed,
                "tampered nested helper must fail verification (full_rehash={full_flag})"
            );
            assert!(
                res_helper.detail.contains("MacOS/port-runner"),
                "{}",
                res_helper.detail
            );
        }
        fs::write(&helper, &orig_helper).unwrap();

        // 9. Replace AND ad-hoc re-sign a nested dylib (`Contents/Frameworks/libnested.dylib`):
        //    even though the dylib has a valid standalone signature, its CDHash no longer satisfies
        //    the bundle's sealed requirement, so verification MUST FAIL!
        let orig_dylib = fs::read(&dylib).unwrap();
        let alt_dylib_rs = root.path().join("alt_dylib.rs");
        fs::write(
            &alt_dylib_rs,
            "#[no_mangle]\npub extern \"C\" fn helper_fn() -> u32 { 99 }\n",
        )
        .unwrap();
        let st_alt = Command::new("rustc")
            .args([
                "--edition=2021",
                "--crate-type",
                "cdylib",
                &alt_dylib_rs.to_string_lossy(),
                "-o",
                &dylib.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(st_alt.status.success());
        codesign_ad_hoc(&dylib);
        assert_ne!(
            fs::read(&dylib).unwrap(),
            orig_dylib,
            "rebuilt alt dylib must have different bytes/CDHash"
        );
        let res_resigned =
            verify_bundle_codesign_fast_in(&app_dir, true, Some(&receipt_cache)).unwrap();
        assert!(
            !res_resigned.passed,
            "swapped & re-signed nested dylib must fail sealed requirement check"
        );
        assert!(
            res_resigned.detail.contains("Frameworks/libnested.dylib"),
            "{}",
            res_resigned.detail
        );
        fs::write(&dylib, &orig_dylib).unwrap();

        // 10. Delete a sealed nested dylib: MUST FAIL!
        fs::remove_file(&dylib).unwrap();
        let res_del_dylib =
            verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(!res_del_dylib.passed, "deleted nested dylib must fail verification");
        assert!(
            res_del_dylib.detail.contains("Frameworks/libnested.dylib"),
            "{}",
            res_del_dylib.detail
        );
        fs::write(&dylib, &orig_dylib).unwrap();

        // 11. Drop an unsealed extra file inside `Contents/Frameworks/` or `Contents/MacOS/`: MUST FAIL!
        let unsealed_fw = frameworks.join("evil.dylib");
        fs::copy(&dylib, &unsealed_fw).unwrap();
        let res_extra_fw =
            verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(!res_extra_fw.passed, "unsealed extra dylib in Frameworks/ must fail");
        assert!(
            res_extra_fw.detail.contains("Frameworks/evil.dylib"),
            "{}",
            res_extra_fw.detail
        );
        fs::remove_file(&unsealed_fw).unwrap();

        let unsealed_helper = macos.join("evil_helper");
        fs::copy(&helper, &unsealed_helper).unwrap();
        let res_extra_helper =
            verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(!res_extra_helper.passed, "unsealed extra helper in MacOS/ must fail");
        assert!(
            res_extra_helper.detail.contains("MacOS/evil_helper"),
            "{}",
            res_extra_helper.detail
        );
        fs::remove_file(&unsealed_helper).unwrap();

        // Final sanity check: restored bundle passes cleanly again!
        let final_ok = verify_bundle_codesign_fast_in(&app_dir, false, Some(&receipt_cache)).unwrap();
        assert!(final_ok.passed, "restored bundle should pass: {}", final_ok.detail);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fast_codesign_verify_handles_non_native_xattr_appledouble_sidecars_strictly() {
        let root = TempDirGuard::create_unique("port-factory-codesign-ad").unwrap();
        let receipt_cache = root.path().join("receipts");
        fs::create_dir_all(&receipt_cache).unwrap();

        let app_dir = root.path().join("AdTest.app");
        let contents = app_dir.join("Contents");
        let macos = contents.join("MacOS");
        let resources = contents.join("Resources");
        let game_dir = resources.join("Game");
        fs::create_dir_all(&macos).unwrap();
        fs::create_dir_all(&game_dir).unwrap();

        fs::write(
            contents.join("Info.plist"),
            crate::steam_library::generate_info_plist("AdTest", "AdTest", "1"),
        )
        .unwrap();
        fs::write(resources.join("game.toml"), "[app]\nid = \"adtest\"\n").unwrap();
        fs::write(game_dir.join("asset1.bin"), vec![0x5Au8; 16 * 1024]).unwrap();

        let stub_rs = root.path().join("stub.rs");
        fs::write(&stub_rs, "fn main() {}\n").unwrap();
        let exe = macos.join("AdTest");
        let st = Command::new("rustc")
            .args([
                "--edition=2021",
                &stub_rs.to_string_lossy(),
                "-o",
                &exe.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));

        codesign_ad_hoc_checked(&app_dir).unwrap();

        let valid_ad = crate::bundle_common::tests::make_synthetic_macos_appledouble();
        let sidecars = [
            contents.join("._Info.plist"),
            contents.join(".__CodeSignature"),
            contents.join("._MacOS"),
            contents.join("._Resources"),
            macos.join("._AdTest"),
            resources.join("._Game"),
            resources.join("._game.toml"),
            game_dir.join("._asset1.bin"),
        ];
        for p in &sidecars {
            fs::write(p, &valid_ad).unwrap();
        }

        // 1. On native-xattr volumes (APFS), even genuine AppleDouble sidecars MUST FAIL.
        let apfs_res =
            verify_bundle_codesign_fast_with_xattr_mode(&app_dir, true, Some(&receipt_cache), true)
                .unwrap();
        assert!(
            !apfs_res.passed,
            "AppleDouble sidecars must fail on native-xattr volumes"
        );
        assert!(apfs_res.detail.contains("unsealed"), "{}", apfs_res.detail);

        // 2. On non-native-xattr volumes (ExFAT / FAT32), genuine AppleDouble sidecars paired
        //    with existing siblings MUST PASS while still hashing all real sealed files.
        let exfat_res = verify_bundle_codesign_fast_with_xattr_mode(
            &app_dir,
            true,
            Some(&receipt_cache),
            false,
        )
        .unwrap();
        assert!(
            exfat_res.passed,
            "genuine AppleDouble sidecars should pass on non-native-xattr volumes: {}",
            exfat_res.detail
        );
        assert_eq!(exfat_res.hashed_files, 2); // game.toml + asset1.bin

        // 3. Orphan AppleDouble (no sibling) MUST FAIL even on non-native-xattr volumes.
        let orphan = game_dir.join("._orphan.bin");
        fs::write(&orphan, &valid_ad).unwrap();
        let orphan_res = verify_bundle_codesign_fast_with_xattr_mode(
            &app_dir,
            true,
            Some(&receipt_cache),
            false,
        )
        .unwrap();
        assert!(!orphan_res.passed, "orphan AppleDouble must fail");
        assert!(
            orphan_res.detail.contains("._orphan.bin"),
            "{}",
            orphan_res.detail
        );
        fs::remove_file(&orphan).unwrap();

        // 4. Tampered non-AppleDouble `._asset1.bin` MUST FAIL.
        let asset_ad = game_dir.join("._asset1.bin");
        fs::write(&asset_ad, b"NOT_APPLEDOUBLE").unwrap();
        let bad_res = verify_bundle_codesign_fast_with_xattr_mode(
            &app_dir,
            true,
            Some(&receipt_cache),
            false,
        )
        .unwrap();
        assert!(!bad_res.passed, "non-AppleDouble ._ file must fail");
        assert!(bad_res.detail.contains("._asset1.bin"), "{}", bad_res.detail);

        // 5. Trailing payload appended to valid AppleDouble MUST FAIL.
        let mut smuggled = valid_ad.clone();
        smuggled.push(0x41);
        fs::write(&asset_ad, &smuggled).unwrap();
        let smug_res = verify_bundle_codesign_fast_with_xattr_mode(
            &app_dir,
            true,
            Some(&receipt_cache),
            false,
        )
        .unwrap();
        assert!(!smug_res.passed, "AppleDouble with trailing bytes must fail");
        assert!(
            smug_res.detail.contains("._asset1.bin"),
            "{}",
            smug_res.detail
        );
        fs::write(&asset_ad, &valid_ad).unwrap();

        // 6. Double-prefixed `._._asset1.bin` MUST FAIL.
        let double_ad = game_dir.join("._._asset1.bin");
        fs::write(&double_ad, &valid_ad).unwrap();
        let double_res = verify_bundle_codesign_fast_with_xattr_mode(
            &app_dir,
            true,
            Some(&receipt_cache),
            false,
        )
        .unwrap();
        assert!(!double_res.passed, "double-prefixed ._._ file must fail");
        assert!(
            double_res.detail.contains("._._asset1.bin"),
            "{}",
            double_res.detail
        );
        fs::remove_file(&double_ad).unwrap();

        // 7. Symlinked `._` sidecar MUST FAIL.
        let sym_ad = resources.join("._game.toml");
        fs::remove_file(&sym_ad).unwrap();
        std::os::unix::fs::symlink("Game/._asset1.bin", &sym_ad).unwrap();
        let sym_res = verify_bundle_codesign_fast_with_xattr_mode(
            &app_dir,
            true,
            Some(&receipt_cache),
            false,
        )
        .unwrap();
        assert!(!sym_res.passed, "symlinked ._ sidecar must fail");
        assert!(sym_res.detail.contains("._game.toml"), "{}", sym_res.detail);
        fs::remove_file(&sym_ad).unwrap();
        fs::write(&sym_ad, &valid_ad).unwrap();

        // 8. Unsealed real file accompanied by a valid AppleDouble sidecar MUST STILL FAIL on the real file.
        let evil = game_dir.join("evil.bin");
        let evil_ad = game_dir.join("._evil.bin");
        fs::write(&evil, b"UNSEALED").unwrap();
        fs::write(&evil_ad, &valid_ad).unwrap();
        let evil_res = verify_bundle_codesign_fast_with_xattr_mode(
            &app_dir,
            true,
            Some(&receipt_cache),
            false,
        )
        .unwrap();
        assert!(!evil_res.passed, "unsealed file with sidecar must still fail");
        assert!(evil_res.detail.contains("evil.bin"), "{}", evil_res.detail);
        fs::remove_file(&evil).unwrap();
        fs::remove_file(&evil_ad).unwrap();

        // Restored bundle passes cleanly again under non-native-xattr mode.
        let restored = verify_bundle_codesign_fast_with_xattr_mode(
            &app_dir,
            true,
            Some(&receipt_cache),
            false,
        )
        .unwrap();
        assert!(restored.passed, "restored bundle should pass: {}", restored.detail);
    }
}
