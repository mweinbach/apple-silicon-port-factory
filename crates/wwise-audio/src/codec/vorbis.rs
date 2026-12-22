//! Wwise Vorbis decoder.
//!
//! Wwise stores a stripped Vorbis stream: no Ogg pages, no identification/comment headers, a
//! reduced setup header whose codebooks are referenced by index into a codebook library shipped
//! with the SDK, and (for blocksize_0 != blocksize_1) audio packets without the packet-type bit
//! and the long-window prev/next flags. We rebuild a standard Vorbis I identification header,
//! setup header and audio packets exactly like vgmstream's `vorbis_custom_utils_wwise.c`
//! (ww2ogg algorithm by hcs) and decode them with our lewton fork (`codec::lewton`), whose floor1
//! synthesis defaults to Wwise's own AVX2 kernel ([`FloorSynthesis::AkAvx2`]) so the decode matches
//! the original engine; `AW2_VORBIS_FLOOR=libvorbis` (or [`FloorSynthesis::Libvorbis`]) restores
//! the spec / libvorbis / vgmstream output.
//!
//! Only the layout used by Alan Wake 2 (Wwise 2022.1, fmt extra 0x30, 2-byte packet headers,
//! "v62": aoTuV 6.03 codebook library, modified packets) plus the "v56" fallback (standard
//! codebook library) are implemented — vgmstream tries the same two in the same order.

use crate::codec::bits::{BitReader, BitWriter};
use crate::codec::lewton;
pub use crate::codec::lewton::audio::FloorSynthesis;
use crate::wem::{Codec, Wem};
use std::sync::Arc;

/// Frame count above which non-truncated Wwise Vorbis `.wem` tracks stream incrementally instead
/// of decoding entirely into a `Vec<f32>` upfront (4 s at 48 kHz).
pub const STREAM_VORBIS_FRAME_THRESHOLD: usize = 48_000 * 4;

/// Uncompressed interleaved `f32` PCM size above which non-truncated Wwise Vorbis `.wem` tracks
/// stream incrementally (~1.5 MiB).
pub const STREAM_VORBIS_PCM_BYTES_THRESHOLD: usize = 1_572_864;

/// Returns `true` when `wem` is a complete (non-truncated) Wwise Vorbis track large enough that
/// incremental packet-by-packet decoding via [`VorbisStream`] should be preferred over eager full
/// PCM decoding.
pub fn should_stream_vorbis(wem: &Wem) -> bool {
    if wem.truncated || wem.codec != Codec::Vorbis {
        return false;
    }
    let Some(v) = wem.vorbis.as_ref() else {
        return false;
    };
    let frames = v.num_samples as usize;
    let pcm_bytes = frames
        .saturating_mul(wem.channels.max(1) as usize)
        .saturating_mul(std::mem::size_of::<f32>());
    frames > STREAM_VORBIS_FRAME_THRESHOLD || pcm_bytes > STREAM_VORBIS_PCM_BYTES_THRESHOLD
}

mod codebooks {
    include!(concat!(env!("OUT_DIR"), "/wwise_codebooks.rs"));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodebookLibrary {
    AoTuV603,
    Standard,
}

#[derive(Debug)]
pub struct VorbisError(pub String);

impl std::fmt::Display for VorbisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for VorbisError {}

/// Process default floor synthesis: `AW2_VORBIS_FLOOR=libvorbis|ak` (default `ak`).
pub fn default_floor() -> FloorSynthesis {
    static F: std::sync::OnceLock<FloorSynthesis> = std::sync::OnceLock::new();
    *F.get_or_init(|| match std::env::var("AW2_VORBIS_FLOOR").as_deref() {
        Ok("libvorbis") | Ok("vorbis") | Ok("spec") => FloorSynthesis::Libvorbis,
        _ => FloorSynthesis::AkAvx2,
    })
}

fn err<T>(m: impl Into<String>) -> Result<T, VorbisError> {
    Err(VorbisError(m.into()))
}

fn ilog(mut v: u32) -> u32 {
    let mut r = 0;
    while v != 0 {
        r += 1;
        v >>= 1;
    }
    r
}

/// `_book_maptype1_quantvals` (Tremor), as used by ww2ogg.
fn book_maptype1_quantvals(entries: u32, dimensions: u32) -> u32 {
    let bits = ilog(entries) as i64;
    let mut vals = (entries as i64) >> ((bits - 1) * (dimensions as i64 - 1) / dimensions as i64);
    loop {
        let mut acc: u64 = 1;
        let mut acc1: u64 = 1;
        for _ in 0..dimensions {
            acc = acc.saturating_mul(vals as u64);
            acc1 = acc1.saturating_mul(vals as u64 + 1);
        }
        if acc <= entries as u64 && acc1 > entries as u64 {
            return vals as u32;
        } else if acc > entries as u64 {
            vals -= 1;
        } else {
            vals += 1;
        }
    }
}

fn lookup_codebook(lib: CodebookLibrary, id: u32) -> Option<&'static [u8]> {
    let list = match lib {
        CodebookLibrary::AoTuV603 => codebooks::AOTUV603,
        CodebookLibrary::Standard => codebooks::STANDARD,
    };
    list.iter().find(|(i, _)| *i == id).map(|(_, b)| *b)
}

/// Rebuilds one packed Wwise codebook into a Vorbis codebook (`ww2ogg_codebook_library_rebuild`).
fn rebuild_codebook(ow: &mut BitWriter, cb: &[u8]) -> Result<(), VorbisError> {
    let mut iw = BitReader::new(cb);
    let g = |iw: &mut BitReader, n: u32| iw.get(n).ok_or_else(|| VorbisError("codebook truncated".into()));
    ow.put(24, 0x564342); // "BCV"
    let dimensions = g(&mut iw, 4)?;
    ow.put(16, dimensions);
    let entries = g(&mut iw, 14)?;
    ow.put(24, entries);
    let ordered = g(&mut iw, 1)?;
    ow.put(1, ordered);
    if ordered != 0 {
        let initial_length = g(&mut iw, 5)?;
        ow.put(5, initial_length);
        let mut current = 0u32;
        while current < entries {
            let nbits = ilog(entries - current);
            let number = g(&mut iw, nbits)?;
            ow.put(nbits, number);
            current += number;
        }
        if current > entries {
            return err("codebook: current_entry out of range");
        }
    } else {
        let cwl_len = g(&mut iw, 3)?;
        let sparse = g(&mut iw, 1)?;
        ow.put(1, sparse);
        if cwl_len == 0 || cwl_len > 5 {
            return err("codebook: nonsense codeword length");
        }
        for _ in 0..entries {
            let mut present = true;
            if sparse != 0 {
                let p = g(&mut iw, 1)?;
                ow.put(1, p);
                present = p != 0;
            }
            if present {
                let len = g(&mut iw, cwl_len)?;
                ow.put(5, len);
            }
        }
    }
    let lookup_type = g(&mut iw, 1)?;
    ow.put(4, lookup_type);
    if lookup_type == 1 {
        let min = g(&mut iw, 32)?;
        ow.put(32, min);
        let max = g(&mut iw, 32)?;
        ow.put(32, max);
        let value_length = g(&mut iw, 4)?;
        ow.put(4, value_length);
        let seq = g(&mut iw, 1)?;
        ow.put(1, seq);
        if dimensions == 0 {
            return err("codebook: zero dimensions");
        }
        let q = book_maptype1_quantvals(entries, dimensions);
        for _ in 0..q {
            let v = g(&mut iw, value_length + 1)?;
            ow.put(value_length + 1, v);
        }
    } else if lookup_type != 0 {
        return err("codebook: invalid lookup type");
    }
    // ww2ogg: "check that we used exactly all bytes" (+1: a fully-used last byte leaves a 0 byte)
    if iw.pos() / 8 + 1 != cb.len() {
        return err(format!("codebook size mismatch ({} vs {})", iw.pos() / 8 + 1, cb.len()));
    }
    Ok(())
}

/// Rebuilt standard Vorbis headers plus the info needed to rebuild audio packets.
pub struct VorbisSetup {
    pub ident: Vec<u8>,
    pub setup: Vec<u8>,
    pub mode_blockflag: Vec<bool>,
    pub mode_bits: u32,
    pub modified_packets: bool,
}

/// `ww2ogg_generate_vorbis_setup` for the external-codebook (`WWV_EXTERNAL_CODEBOOKS` /
/// `WWV_AOTUV603_CODEBOOKS`) layouts.
pub fn rebuild_setup(
    wsetup: &[u8],
    channels: u32,
    lib: CodebookLibrary,
) -> Result<(Vec<u8>, Vec<bool>, u32), VorbisError> {
    let mut iw = BitReader::new(wsetup);
    let mut ow = BitWriter::new();
    macro_rules! g {
        ($n:expr) => {
            iw.get($n).ok_or_else(|| VorbisError("setup truncated".into()))?
        };
    }
    macro_rules! copy {
        ($n:expr) => {{
            let v = g!($n);
            ow.put($n, v);
            v
        }};
    }
    ow.put(8, 0x05);
    for &c in b"vorbis" {
        ow.put(8, c as u32);
    }
    // Codebooks
    let codebook_count = copy!(8) + 1;
    for _ in 0..codebook_count {
        let id = g!(10);
        let cb = lookup_codebook(lib, id).ok_or_else(|| VorbisError(format!("codebook id {:#x} not in library", id)))?;
        rebuild_codebook(&mut ow, cb)?;
    }
    // Time domain transforms (placeholder)
    ow.put(6, 0);
    ow.put(16, 0);
    // Floors
    let floor_count = copy!(6) + 1;
    for _ in 0..floor_count {
        ow.put(16, 1); // floor type 1
        let partitions = copy!(5);
        let mut class_list = [0u32; 32];
        let mut max_class = 0;
        for j in 0..partitions as usize {
            let c = copy!(4);
            class_list[j] = c;
            max_class = max_class.max(c);
        }
        let mut class_dims = [0u32; 17];
        for j in 0..=max_class as usize {
            class_dims[j] = copy!(3) + 1;
            let subclasses = copy!(2);
            if subclasses != 0 {
                let masterbook = copy!(8);
                if masterbook >= codebook_count {
                    return err("invalid floor1 masterbook");
                }
            }
            for _ in 0..(1u32 << subclasses) {
                let book_plus1 = copy!(8) as i32;
                let book = book_plus1 - 1;
                if book >= 0 && book as u32 >= codebook_count {
                    return err("invalid floor1 subclass book");
                }
            }
        }
        let _mult = copy!(2);
        let rangebits = copy!(4);
        for j in 0..partitions as usize {
            for _ in 0..class_dims[class_list[j] as usize] {
                copy!(rangebits);
            }
        }
    }
    // Residues
    let residue_count = copy!(6) + 1;
    for _ in 0..residue_count {
        let rtype = g!(2);
        ow.put(16, rtype);
        if rtype > 2 {
            return err("invalid residue type");
        }
        copy!(24); // begin
        copy!(24); // end
        copy!(24); // partition size - 1
        let classifications = copy!(6) + 1;
        let classbook = copy!(8);
        if classbook >= codebook_count {
            return err("invalid residue classbook");
        }
        let mut cascade = [0u32; 65];
        for j in 0..classifications as usize {
            let low = copy!(3);
            let flag = copy!(1);
            let high = if flag != 0 { copy!(5) } else { 0 };
            cascade[j] = high * 8 + low;
        }
        for j in 0..classifications as usize {
            for k in 0..8 {
                if cascade[j] & (1 << k) != 0 {
                    let book = copy!(8);
                    if book >= codebook_count {
                        return err("invalid residue book");
                    }
                }
            }
        }
    }
    // Mappings
    let mapping_count = copy!(6) + 1;
    for _ in 0..mapping_count {
        ow.put(16, 0); // mapping type 0
        let submaps_flag = copy!(1);
        let submaps = if submaps_flag != 0 { copy!(4) + 1 } else { 1 };
        let square_polar = copy!(1);
        if square_polar != 0 {
            let steps = copy!(8) + 1;
            let bits = ilog(channels - 1);
            for _ in 0..steps {
                let mag = copy!(bits);
                let ang = copy!(bits);
                if ang == mag || mag >= channels || ang >= channels {
                    return err("invalid coupling");
                }
            }
        }
        let reserved = copy!(2);
        if reserved != 0 {
            return err("mapping reserved field nonzero");
        }
        if submaps > 1 {
            for _ in 0..channels {
                let mux = copy!(4);
                if mux >= submaps {
                    return err("mapping_mux >= submaps");
                }
            }
        }
        for _ in 0..submaps {
            copy!(8); // time config
            let floor = copy!(8);
            if floor >= floor_count {
                return err("invalid floor mapping");
            }
            let residue = copy!(8);
            if residue >= residue_count {
                return err("invalid residue mapping");
            }
        }
    }
    // Modes
    let mode_count = copy!(6) + 1;
    let mode_bits = ilog(mode_count - 1);
    let mut blockflags = Vec::with_capacity(mode_count as usize);
    for _ in 0..mode_count {
        let bf = copy!(1);
        blockflags.push(bf != 0);
        ow.put(16, 0); // window type
        ow.put(16, 0); // transform type
        let mapping = copy!(8);
        if mapping >= mapping_count {
            return err("invalid mode mapping");
        }
    }
    ow.put(1, 1); // framing
    Ok((ow.finish(), blockflags, mode_bits))
}

/// Standard Vorbis identification header (vgmstream `build_header_identification`).
pub fn build_ident(channels: u8, sample_rate: u32, bs0_exp: u8, bs1_exp: u8) -> Vec<u8> {
    let mut b = vec![0x01];
    b.extend_from_slice(b"vorbis");
    b.extend_from_slice(&0u32.to_le_bytes());
    b.push(channels);
    b.extend_from_slice(&sample_rate.to_le_bytes());
    b.extend_from_slice(&[0; 12]);
    b.push((bs1_exp << 4) | bs0_exp);
    b.push(1);
    b
}

struct ParsedVorbisHeader {
    channels: u16,
    sample_rate: u32,
    num_samples: u32,
    library: CodebookLibrary,
    ident: lewton::header::IdentHeader,
    setup: lewton::header::SetupHeader,
    blockflags: Vec<bool>,
    mode_bits: u32,
    modified: bool,
    audio_start: usize,
    end: usize,
}

fn init_vorbis_header(buf: &[u8], wem: &Wem) -> Result<(ParsedVorbisHeader, Vec<u8>, Vec<u8>), VorbisError> {
    if !codebooks::AVAILABLE {
        return err("Wwise codebooks unavailable: third_party/vgmstream missing at build time (run ./scripts/third_party.sh vgmstream)");
    }
    let v = wem
        .vorbis
        .as_ref()
        .ok_or_else(|| VorbisError("not a Wwise Vorbis wem".into()))?;
    let data_start = wem.data.offset;
    let end = (data_start + wem.data.size).min(buf.len());
    let setup_off = data_start + v.seek_table_size as usize;
    if setup_off + 2 > end {
        return err("setup packet out of range");
    }
    let setup_size = u16::from_le_bytes([buf[setup_off], buf[setup_off + 1]]) as usize;
    let wsetup = buf
        .get(setup_off + 2..setup_off + 2 + setup_size)
        .ok_or_else(|| VorbisError("setup packet truncated".into()))?;
    let ident_bytes = build_ident(
        wem.channels as u8,
        wem.sample_rate,
        v.blocksize_0_exp,
        v.blocksize_1_exp,
    );
    let ident = lewton::header::read_header_ident(&ident_bytes)
        .map_err(|e| VorbisError(format!("ident: {:?}", e)))?;
    // vgmstream: .wem defaults to aoTuV 6.03 codebooks, retrying with the standard library.
    let mut last_err = String::new();
    for lib in [CodebookLibrary::AoTuV603, CodebookLibrary::Standard] {
        let (setup_bytes, blockflags, mode_bits) = match rebuild_setup(wsetup, wem.channels as u32, lib) {
            Ok(x) => x,
            Err(e) => {
                last_err = e.0;
                continue;
            }
        };
        let setup = match lewton::header::read_header_setup(
            &setup_bytes,
            ident.audio_channels,
            (ident.blocksize_0, ident.blocksize_1),
        ) {
            Ok(s) => s,
            Err(e) => {
                last_err = format!("setup: {:?}", e);
                continue;
            }
        };
        let hdr = ParsedVorbisHeader {
            channels: wem.channels,
            sample_rate: wem.sample_rate,
            num_samples: v.num_samples,
            library: lib,
            ident,
            setup,
            blockflags,
            mode_bits,
            // vgmstream setup_version_config: equal blocksizes keep standard packets.
            modified: v.blocksize_0_exp != v.blocksize_1_exp,
            audio_start: data_start + v.audio_offset as usize,
            end,
        };
        return Ok((hdr, ident_bytes, setup_bytes));
    }
    err(format!(
        "could not rebuild Vorbis setup with either codebook library: {}",
        last_err
    ))
}

fn read_next_packet(
    buf: &[u8],
    pos: &mut usize,
    end: usize,
    modified: bool,
    mode_bits: u32,
    blockflags: &[bool],
    prev_blockflag: &mut bool,
) -> Option<Result<Vec<u8>, VorbisError>> {
    if *pos + 2 > end {
        return None;
    }
    let size = u16::from_le_bytes([buf[*pos], buf[*pos + 1]]) as usize;
    let start = *pos + 2;
    if size == 0 || start + size > end {
        return None; // EOF or truncated (prefetch) tail
    }
    let payload = &buf[start..start + size];
    *pos = start + size;
    if !modified {
        return Some(Ok(payload.to_vec()));
    }
    // Next packet's first byte (for the long-window next flag), unless at EOF.
    // vgmstream reads `header + 1` bytes past the packet from the file (not clamped to the
    // data chunk) and uses that byte whenever the read succeeds.
    let next_first = buf.get(*pos + 2).copied();
    let mut iw = BitReader::new(payload);
    let mut ow = BitWriter::new();
    ow.put(1, 0); // packet type: audio
    let mode = iw.get(mode_bits).unwrap_or(0);
    ow.put(mode_bits, mode);
    let remainder = iw.get(8 - mode_bits).unwrap_or(0);
    let Some(&bf) = blockflags.get(mode as usize) else {
        return Some(err(format!("invalid mode {}", mode)));
    };
    if bf {
        let next_bf = match next_first {
            Some(b) => {
                let mut nw = BitReader::new(std::slice::from_ref(&b));
                let nm = nw.get(mode_bits).unwrap_or(0);
                blockflags.get(nm as usize).copied().unwrap_or(false)
            }
            None => false,
        };
        ow.put(1, *prev_blockflag as u32);
        ow.put(1, next_bf as u32);
    }
    *prev_blockflag = bf;
    ow.put(8 - mode_bits, remainder);
    for &b in &payload[1..] {
        ow.put(8, b as u32);
    }
    Some(Ok(ow.finish()))
}

/// Exact number of samples `lewton` emits for a single audio packet once `PreviousWindowRight`
/// has been primed by at least one preceding audio packet.
#[inline]
fn decoded_packet_samples(
    bs0_exp: u8,
    bs1_exp: u8,
    modified: bool,
    prev_bf: bool,
    cur_bf: bool,
    next_bf: bool,
) -> usize {
    let n = 1usize << if cur_bf { bs1_exp } else { bs0_exp };
    if !cur_bf || !modified {
        return n >> 1;
    }
    let bs0 = 1usize << bs0_exp;
    let left_start = if prev_bf { 0 } else { (n - bs0) >> 2 };
    let right_start = if next_bf { n >> 1 } else { (n * 3 - bs0) >> 2 };
    right_start - left_start
}

/// Streaming Wwise Vorbis decoder over a complete (or prefetch-truncated) .wem buffer.
pub struct WwiseVorbisDecoder<'a> {
    buf: &'a [u8],
    pub channels: u16,
    pub sample_rate: u32,
    pub num_samples: u32,
    pub library: CodebookLibrary,
    ident: lewton::header::IdentHeader,
    setup: lewton::header::SetupHeader,
    pwr: lewton::audio::PreviousWindowRight,
    pub floor: FloorSynthesis,
    /// Rebuilt standard Vorbis identification / setup headers.
    pub ident_header: Vec<u8>,
    pub setup_header: Vec<u8>,
    blockflags: Vec<bool>,
    mode_bits: u32,
    modified: bool,
    prev_blockflag: bool,
    pos: usize,
    end: usize,
    emitted: u64,
}

impl<'a> WwiseVorbisDecoder<'a> {
    pub fn new(buf: &'a [u8], wem: &Wem) -> Result<Self, VorbisError> {
        let (hdr, ident_header, setup_header) = init_vorbis_header(buf, wem)?;
        Ok(Self {
            buf,
            channels: hdr.channels,
            sample_rate: hdr.sample_rate,
            num_samples: hdr.num_samples,
            library: hdr.library,
            ident: hdr.ident,
            setup: hdr.setup,
            pwr: lewton::audio::PreviousWindowRight::new(),
            floor: default_floor(),
            ident_header,
            setup_header,
            blockflags: hdr.blockflags,
            mode_bits: hdr.mode_bits,
            modified: hdr.modified,
            prev_blockflag: false,
            pos: hdr.audio_start,
            end: hdr.end,
            emitted: 0,
        })
    }

    /// Rebuilds the next Wwise packet into a standard Vorbis audio packet
    /// (`ww2ogg_generate_vorbis_packet`, WWV_MODIFIED branch).
    pub fn next_packet(&mut self) -> Option<Result<Vec<u8>, VorbisError>> {
        read_next_packet(
            self.buf,
            &mut self.pos,
            self.end,
            self.modified,
            self.mode_bits,
            &self.blockflags,
            &mut self.prev_blockflag,
        )
    }

    /// Decodes the next packet; returns planar f32 samples (empty for the first packet).
    /// `None` at end of stream. Output is clipped to the header's `num_samples`.
    pub fn decode_packet(&mut self) -> Option<Result<Vec<Vec<f32>>, VorbisError>> {
        loop {
            let pkt = match self.next_packet()? {
                Ok(p) => p,
                Err(e) => return Some(Err(e)),
            };
            let res: Result<Vec<Vec<f32>>, _> =
                lewton::audio::read_audio_packet_generic_with(&self.ident, &self.setup, &pkt, &mut self.pwr, self.floor);
            let mut pcm = match res {
                Ok(p) => p,
                Err(lewton::audio::AudioReadError::AudioIsHeader) => continue,
                Err(e) => return Some(Err(VorbisError(format!("audio packet: {:?}", e)))),
            };
            let n = pcm.first().map(|c| c.len()).unwrap_or(0) as u64;
            let left = (self.num_samples as u64).saturating_sub(self.emitted);
            if n > left {
                for c in &mut pcm {
                    c.truncate(left as usize);
                }
            }
            self.emitted += n.min(left);
            return Some(Ok(pcm));
        }
    }

    /// Decodes the whole stream to interleaved f32.
    pub fn decode_all(mut self) -> Result<Vec<f32>, VorbisError> {
        let ch = self.channels as usize;
        let mut out = Vec::with_capacity(self.num_samples as usize * ch);
        while let Some(p) = self.decode_packet() {
            let p = p?;
            let n = p.first().map(|c| c.len()).unwrap_or(0);
            for i in 0..n {
                for c in 0..ch {
                    out.push(p[c][i]);
                }
            }
        }
        Ok(out)
    }

    pub fn samples_emitted(&self) -> u64 {
        self.emitted
    }
}

const PACKET_CHECKPOINT_STRIDE: usize = 64;

#[derive(Debug, Clone, Copy)]
struct PacketCheckpoint {
    /// Byte offset of audio packet `k`'s 2-byte length prefix inside `bytes`.
    offset: usize,
    /// Byte offset of the immediately preceding audio packet `k - 1` (for `PreviousWindowRight` priming).
    prev_offset: usize,
    /// Blockflag of audio packet `k - 1`.
    prev_bf: bool,
    /// Blockflag of audio packet `k - 2`.
    prev_prev_bf: bool,
    /// Whether at least one audio packet preceded `k`.
    have_prev: bool,
    /// Cumulative emitted samples strictly before packet `k` (matching [`WwiseVorbisDecoder`]).
    sample_start: usize,
    /// Zero-based index of audio packet `k`.
    pkt_idx: usize,
}

/// Shared compressed `.wem` bytes and parsed Vorbis headers so multiple voices can open
/// independent incremental [`VorbisStream`] cursors without copying media or rebuilding codebooks.
pub struct VorbisStreamSource {
    bytes: Arc<[u8]>,
    header: ParsedVorbisHeader,
    loop_points: Option<(u32, u32)>,
    akd_gain: f32,
    channel_config_type: u8,
    channel_mask: u32,
}

impl VorbisStreamSource {
    pub fn new(bytes: Arc<[u8]>, wem: &Wem) -> Result<Self, VorbisError> {
        let (header, _, _) = init_vorbis_header(&bytes, wem)?;
        Ok(Self {
            bytes,
            header,
            loop_points: wem.loop_points,
            akd_gain: wem.akd_gain(),
            channel_config_type: wem.channel_config_type,
            channel_mask: wem.channel_mask,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.header.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.header.channels
    }

    pub fn total_frames(&self) -> usize {
        self.header.num_samples as usize
    }

    pub fn loop_points(&self) -> Option<(u32, u32)> {
        self.loop_points
    }

    pub fn akd_gain(&self) -> f32 {
        self.akd_gain
    }

    pub fn library(&self) -> CodebookLibrary {
        self.header.library
    }

    pub fn channel_config_type(&self) -> u8 {
        self.channel_config_type
    }

    pub fn channel_mask(&self) -> u32 {
        self.channel_mask
    }

    pub fn open(self: &Arc<Self>, floor: FloorSynthesis) -> VorbisStream {
        VorbisStream::from_source(self.clone(), floor)
    }
}

/// Real incremental packet-by-packet Wwise Vorbis decoder owning shared compressed `.wem` bytes.
///
/// Only the single active packet's decoded planar PCM is kept buffered at a time; seeking and
/// looping use a lazily-populated packet-header checkpoint index (scanning only 2-byte Wwise
/// packet lengths and mode bits, never trusting potentially pre-roll-shifted Wwise seek table
/// sample counters blindly) to reset `PreviousWindowRight`, decode the single priming packet
/// `k - 1`, and resume bit-identically with [`WwiseVorbisDecoder`].
pub struct VorbisStream {
    source: Arc<VorbisStreamSource>,
    pwr: lewton::audio::PreviousWindowRight,
    floor: FloorSynthesis,
    prev_blockflag: bool,
    pos: usize,
    emitted: u64,
    pending: Vec<Vec<f32>>,
    pending_pos: usize,
    pending_len: usize,
    eof: bool,
    checkpoints: Vec<PacketCheckpoint>,
}

const _: () = {
    fn assert_send_sync<T: Send + Sync>() {}
    let _ = assert_send_sync::<VorbisStreamSource>;
    let _ = assert_send_sync::<VorbisStream>;
};

impl VorbisStream {
    /// Create a streaming decoder over compressed Wwise Vorbis `.wem` bytes using [`default_floor`].
    pub fn new(bytes: Arc<[u8]>) -> Result<Self, VorbisError> {
        Self::with_floor(bytes, default_floor())
    }

    /// Create a streaming decoder with an explicit [`FloorSynthesis`] mode.
    pub fn with_floor(bytes: Arc<[u8]>, floor: FloorSynthesis) -> Result<Self, VorbisError> {
        let wem = Wem::parse(&bytes).map_err(|e| VorbisError(e.to_string()))?;
        let source = Arc::new(VorbisStreamSource::new(bytes, &wem)?);
        Ok(Self::from_source(source, floor))
    }

    /// Open a new independent cursor over an already-parsed [`VorbisStreamSource`].
    pub fn from_source(source: Arc<VorbisStreamSource>, floor: FloorSynthesis) -> Self {
        let audio_start = source.header.audio_start;
        Self {
            source,
            pwr: lewton::audio::PreviousWindowRight::new(),
            floor,
            prev_blockflag: false,
            pos: audio_start,
            emitted: 0,
            pending: Vec::new(),
            pending_pos: 0,
            pending_len: 0,
            eof: false,
            checkpoints: vec![PacketCheckpoint {
                offset: audio_start,
                prev_offset: audio_start,
                prev_bf: false,
                prev_prev_bf: false,
                have_prev: false,
                sample_start: 0,
                pkt_idx: 0,
            }],
        }
    }

    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.source.header.sample_rate
    }

    #[inline]
    pub fn channels(&self) -> u16 {
        self.source.header.channels
    }

    #[inline]
    pub fn total_frames(&self) -> usize {
        self.source.header.num_samples as usize
    }

    #[inline]
    pub fn loop_points(&self) -> Option<(u32, u32)> {
        self.source.loop_points
    }

    #[inline]
    pub fn akd_gain(&self) -> f32 {
        self.source.akd_gain
    }

    #[inline]
    pub fn library(&self) -> CodebookLibrary {
        self.source.header.library
    }

    #[inline]
    pub fn floor(&self) -> FloorSynthesis {
        self.floor
    }

    #[inline]
    pub fn set_floor(&mut self, floor: FloorSynthesis) {
        self.floor = floor;
    }

    /// Current read position in frames (`0..=total_frames()`).
    #[inline]
    pub fn position(&self) -> usize {
        (self.emitted as usize).saturating_sub(self.pending_len - self.pending_pos)
    }

    #[inline]
    pub fn is_eof(&self) -> bool {
        self.eof && self.pending_pos == self.pending_len
    }

    /// Rewind to frame 0, resetting `PreviousWindowRight` and dropping the buffered packet.
    pub fn reset(&mut self) {
        self.pwr = lewton::audio::PreviousWindowRight::new();
        self.prev_blockflag = false;
        self.pos = self.source.header.audio_start;
        self.emitted = 0;
        self.pending_pos = 0;
        self.pending_len = 0;
        self.eof = false;
    }

    /// Seek bit-identically to `target_frame` (clamped to [`Self::total_frames`]).
    pub fn seek(&mut self, target_frame: usize) -> Result<(), VorbisError> {
        let total = self.total_frames();
        let target = target_frame.min(total);
        if target == 0 {
            self.reset();
            return Ok(());
        }
        let pending_start = (self.emitted as usize).saturating_sub(self.pending_len);
        let pending_end = self.emitted as usize;
        if target >= pending_start && target <= pending_end && (self.pending_len > 0 || (target == pending_end && !self.eof)) {
            self.pending_pos = target - pending_start;
            if target < pending_end {
                self.eof = false;
            }
            return Ok(());
        }
        if target == total {
            self.pos = self.source.header.end;
            self.emitted = total as u64;
            self.pending_pos = 0;
            self.pending_len = 0;
            self.eof = true;
            return Ok(());
        }

        // Start from the latest cached checkpoint at or before `target`.
        let cp_idx = self
            .checkpoints
            .partition_point(|cp| cp.sample_start <= target)
            .saturating_sub(1);
        let cp = self.checkpoints[cp_idx];

        let hdr = &self.source.header;
        let buf = &self.source.bytes;
        let end = hdr.end;
        let mode_mask = (1u32 << hdr.mode_bits) - 1;
        let bs0_exp = hdr.ident.blocksize_0;
        let bs1_exp = hdr.ident.blocksize_1;

        let mut pos = cp.offset;
        let mut prev_offset = cp.prev_offset;
        let mut prev_bf = cp.prev_bf;
        let mut prev_prev_bf = cp.prev_prev_bf;
        let mut have_prev = cp.have_prev;
        let mut sample_start = cp.sample_start;
        let mut pkt_idx = cp.pkt_idx;

        loop {
            if pos + 2 > end {
                self.pos = end;
                self.emitted = sample_start.min(total) as u64;
                self.pending_pos = 0;
                self.pending_len = 0;
                self.eof = true;
                return Ok(());
            }
            let size = u16::from_le_bytes([buf[pos], buf[pos + 1]]) as usize;
            let start = pos + 2;
            if size == 0 || start + size > end {
                self.pos = end;
                self.emitted = sample_start.min(total) as u64;
                self.pending_pos = 0;
                self.pending_len = 0;
                self.eof = true;
                return Ok(());
            }
            let next_pos = start + size;
            let first_byte = buf[start];
            if !hdr.modified && (first_byte & 1) != 0 {
                // Header packet inside audio stream: skipped without affecting window state.
                pos = next_pos;
                continue;
            }
            let cur_bf = if hdr.modified {
                let mode = (first_byte as u32) & mode_mask;
                *hdr.blockflags
                    .get(mode as usize)
                    .ok_or_else(|| VorbisError(format!("invalid mode {}", mode)))?
            } else {
                let mode = ((first_byte as u32) >> 1) & mode_mask;
                hdr.blockflags.get(mode as usize).copied().unwrap_or(false)
            };
            let next_bf = if hdr.modified && cur_bf {
                buf.get(next_pos + 2).copied().map_or(false, |b| {
                    let nm = (b as u32) & mode_mask;
                    hdr.blockflags.get(nm as usize).copied().unwrap_or(false)
                })
            } else {
                false
            };

            let count = if !have_prev {
                0
            } else {
                decoded_packet_samples(bs0_exp, bs1_exp, hdr.modified, prev_bf, cur_bf, next_bf)
            };

            if have_prev && sample_start + count > target {
                // Prime `PreviousWindowRight` by decoding only the single preceding audio packet
                // `k - 1` (its right overlap half depends solely on its own spectrum and `cur_bf`).
                self.pwr = lewton::audio::PreviousWindowRight::new();
                self.pos = prev_offset;
                self.prev_blockflag = prev_prev_bf;
                self.emitted = 0;
                self.pending_pos = 0;
                self.pending_len = 0;
                self.eof = false;
                if !self.decode_one_packet()? {
                    return Ok(());
                }
                self.emitted = sample_start as u64;
                if !self.fill_pending()? {
                    return Ok(());
                }
                self.pending_pos = (target - sample_start).min(self.pending_len);
                return Ok(());
            }

            prev_prev_bf = prev_bf;
            prev_bf = cur_bf;
            prev_offset = pos;
            have_prev = true;
            sample_start += count;
            pos = next_pos;
            pkt_idx += 1;
            if pkt_idx % PACKET_CHECKPOINT_STRIDE == 0
                && self.checkpoints.last().map_or(true, |last| pos > last.offset)
            {
                self.checkpoints.push(PacketCheckpoint {
                    offset: pos,
                    prev_offset,
                    prev_bf,
                    prev_prev_bf,
                    have_prev,
                    sample_start,
                    pkt_idx,
                });
            }
        }
    }

    /// Decode the next non-header audio packet into `self.pending`. Returns `false` at EOF.
    fn decode_one_packet(&mut self) -> Result<bool, VorbisError> {
        let hdr = &self.source.header;
        if self.emitted >= hdr.num_samples as u64 {
            self.pending_pos = 0;
            self.pending_len = 0;
            self.eof = true;
            return Ok(false);
        }
        loop {
            let Some(pkt_res) = read_next_packet(
                &self.source.bytes,
                &mut self.pos,
                hdr.end,
                hdr.modified,
                hdr.mode_bits,
                &hdr.blockflags,
                &mut self.prev_blockflag,
            ) else {
                self.pending_pos = 0;
                self.pending_len = 0;
                self.eof = true;
                return Ok(false);
            };
            let pkt = pkt_res?;
            let res: Result<Vec<Vec<f32>>, _> = lewton::audio::read_audio_packet_generic_with(
                &hdr.ident,
                &hdr.setup,
                &pkt,
                &mut self.pwr,
                self.floor,
            );
            let mut pcm = match res {
                Ok(p) => p,
                Err(lewton::audio::AudioReadError::AudioIsHeader) => continue,
                Err(e) => return Err(VorbisError(format!("audio packet: {:?}", e))),
            };
            let n = pcm.first().map_or(0, |c| c.len()) as u64;
            let left = (hdr.num_samples as u64).saturating_sub(self.emitted);
            let keep = n.min(left) as usize;
            if keep < n as usize {
                for c in &mut pcm {
                    c.truncate(keep);
                }
            }
            self.emitted += keep as u64;
            self.pending = pcm;
            self.pending_pos = 0;
            self.pending_len = keep;
            return Ok(true);
        }
    }

    fn fill_pending(&mut self) -> Result<bool, VorbisError> {
        if self.pending_pos < self.pending_len {
            return Ok(true);
        }
        if self.eof {
            return Ok(false);
        }
        while self.decode_one_packet()? {
            if self.pending_len > 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Ensure at least one decoded frame is ready (unless at EOF) and return `(planar, start, end)`.
    pub(crate) fn peek_buffered(&mut self) -> Result<(&[Vec<f32>], usize, usize), VorbisError> {
        let _ = self.fill_pending()?;
        Ok((&self.pending, self.pending_pos, self.pending_len))
    }

    /// Consume `frames` from the active buffered packet after [`Self::peek_buffered`].
    #[inline]
    pub(crate) fn consume(&mut self, frames: usize) {
        debug_assert!(self.pending_pos + frames <= self.pending_len);
        self.pending_pos += frames;
    }

    /// Decode up to `max_frames` planar `f32` frames into `out[ch][offset..]`. Returns frames written.
    pub fn pull_planar(&mut self, out: &mut [Vec<f32>], offset: usize, max_frames: usize) -> Result<usize, VorbisError> {
        let ch = self.channels() as usize;
        let mut written = 0usize;
        while written < max_frames {
            if !self.fill_pending()? {
                break;
            }
            let avail = self.pending_len - self.pending_pos;
            let take = (max_frames - written).min(avail);
            for c in 0..ch {
                out[c][offset + written..offset + written + take]
                    .copy_from_slice(&self.pending[c][self.pending_pos..self.pending_pos + take]);
            }
            self.pending_pos += take;
            written += take;
        }
        Ok(written)
    }

    /// Decode interleaved `f32` frames into `out` (length truncated to a multiple of `channels()`).
    /// Returns the number of frames written (`0` at EOF).
    pub fn pull(&mut self, out: &mut [f32]) -> Result<usize, VorbisError> {
        let ch = self.channels() as usize;
        if ch == 0 {
            return Ok(0);
        }
        let max_frames = out.len() / ch;
        let mut written = 0usize;
        while written < max_frames {
            if !self.fill_pending()? {
                break;
            }
            let avail = self.pending_len - self.pending_pos;
            let take = (max_frames - written).min(avail);
            for i in 0..take {
                let dst = (written + i) * ch;
                for c in 0..ch {
                    out[dst + c] = self.pending[c][self.pending_pos + i];
                }
            }
            self.pending_pos += take;
            written += take;
        }
        Ok(written)
    }

    /// Decode interleaved `f32` frames while wrapping `[loop_start, loop_end)` via [`Self::seek`].
    /// Returns the number of frames written (`0` if `loop_start >= loop_end` or the loop slice is empty).
    pub fn pull_looped(&mut self, out: &mut [f32], loop_start: usize, loop_end: usize) -> Result<usize, VorbisError> {
        let ch = self.channels() as usize;
        if ch == 0 {
            return Ok(0);
        }
        let le = loop_end.min(self.total_frames());
        if loop_start >= le {
            return Ok(0);
        }
        let max_frames = out.len() / ch;
        let mut written = 0usize;
        while written < max_frames {
            let pos = self.position();
            if pos >= le {
                self.seek(loop_start)?;
            }
            let room = le.saturating_sub(self.position());
            if room == 0 {
                break;
            }
            let want = (max_frames - written).min(room);
            let got = self.pull(&mut out[written * ch..(written + want) * ch])?;
            if got == 0 {
                if self.position() > loop_start {
                    self.seek(loop_start)?;
                    continue;
                }
                break;
            }
            written += got;
        }
        Ok(written)
    }

    /// Advance the stream cursor by `frames` without allocating full-track PCM. For skips larger
    /// than two long blocks, uses [`Self::seek`] to bypass decoding intermediate packets.
    /// Returns the actual number of frames skipped.
    pub fn advance(&mut self, frames: usize) -> Result<usize, VorbisError> {
        if frames == 0 || self.is_eof() {
            return Ok(0);
        }
        let start = self.position();
        let avail = self.pending_len - self.pending_pos;
        if frames <= avail {
            self.pending_pos += frames;
            return Ok(frames);
        }
        let rem = frames - avail;
        let max_block = 1usize << self.source.header.ident.blocksize_1;
        if rem <= max_block * 2 {
            self.pending_pos = self.pending_len;
            let mut left = rem;
            while left > 0 {
                if !self.fill_pending()? {
                    break;
                }
                let take = left.min(self.pending_len - self.pending_pos);
                self.pending_pos += take;
                left -= take;
            }
            Ok(frames - left)
        } else {
            self.seek(start.saturating_add(frames))?;
            Ok(self.position().saturating_sub(start))
        }
    }

    /// Alias for [`Self::advance`].
    #[inline]
    pub fn skip(&mut self, frames: usize) -> Result<usize, VorbisError> {
        self.advance(frames)
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;

    pub(crate) fn codebooks_available() -> bool {
        codebooks::AVAILABLE
    }

    fn find_vq_codebook_id() -> u32 {
        // Pick a compact lookup_type=1 codebook with dimensions dividing 16 from aoTuV 6.03.
        for &(id, raw) in codebooks::AOTUV603 {
            let mut iw = BitReader::new(raw);
            let Some(dims) = iw.get(4) else { continue };
            let Some(entries) = iw.get(14) else { continue };
            if !(matches!(dims, 1 | 2 | 4) && entries >= 4 && entries <= 256) {
                continue;
            }
            let Some(ordered) = iw.get(1) else { continue };
            if ordered != 0 {
                if iw.get(5).is_none() {
                    continue;
                }
                let mut cur = 0u32;
                let mut ok = true;
                while cur < entries {
                    let Some(num) = iw.get(ilog(entries - cur)) else {
                        ok = false;
                        break;
                    };
                    cur += num;
                }
                if !ok || cur != entries {
                    continue;
                }
            } else {
                let Some(cwl) = iw.get(3) else { continue };
                let Some(sparse) = iw.get(1) else { continue };
                if cwl == 0 || cwl > 5 {
                    continue;
                }
                let mut ok = true;
                for _ in 0..entries {
                    let present = if sparse != 0 {
                        match iw.get(1) {
                            Some(p) => p != 0,
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    } else {
                        true
                    };
                    if present && iw.get(cwl).is_none() {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    continue;
                }
            }
            let Some(lt) = iw.get(1) else { continue };
            if lt != 1 {
                continue;
            }
            // Verify the codebook rebuilds and parses cleanly through lewton.
            let mut ow = BitWriter::new();
            if rebuild_codebook(&mut ow, raw).is_ok() {
                return id;
            }
        }
        panic!("no suitable lookup_type=1 codebook found in AOTUV603");
    }

    fn build_minimal_wsetup(cb_id: u32, two_modes: bool) -> Vec<u8> {
        let mut w = BitWriter::new();
        // 1 codebook (used as both classbook and residue VQ book)
        w.put(8, 0); // codebook_count - 1 = 0
        w.put(10, cb_id);
        // 1 floor1 with 1 partition whose single post uses unused book (-1 -> 0)
        w.put(6, 0); // floor_count - 1 = 0
        w.put(5, 1); // partitions = 1
        w.put(4, 0); // class_list[0] = 0
        w.put(3, 0); // class_dim - 1 = 0 (dim 1)
        w.put(2, 0); // subclasses = 0
        w.put(8, 0); // book_plus1 = 0 (book = -1, unused post)
        w.put(2, 0); // mult - 1 = 0 (range 256 -> 8 bits per endpoint)
        w.put(4, 4); // rangebits = 4
        w.put(4, 8); // x_list[2] = 8
        // 1 residue (type 0), begin=0, end=16, partition_size=16, classifications=1, cascade=0x01
        w.put(6, 0); // residue_count - 1 = 0
        w.put(2, 0); // residue type 0
        w.put(24, 0); // begin
        w.put(24, 16); // end
        w.put(24, 15); // partition_size - 1 = 15
        w.put(6, 0); // classifications - 1 = 0
        w.put(8, 0); // classbook = 0
        w.put(3, 1); // cascade low = 1
        w.put(1, 0); // cascade high flag = 0
        w.put(8, 0); // pass-0 book = 0
        // 1 mapping (type 0, 1 submap, no coupling)
        w.put(6, 0); // mapping_count - 1 = 0
        w.put(1, 0); // submaps_flag = 0
        w.put(1, 0); // square_polar = 0
        w.put(2, 0); // reserved
        w.put(8, 0); // time config
        w.put(8, 0); // floor = 0
        w.put(8, 0); // residue = 0
        // Modes
        if two_modes {
            w.put(6, 1); // mode_count = 2
            w.put(1, 0); // mode 0: short block
            w.put(8, 0); // mapping 0
            w.put(1, 1); // mode 1: long block
            w.put(8, 0); // mapping 0
        } else {
            w.put(6, 0); // mode_count = 1
            w.put(1, 0); // mode 0
            w.put(8, 0); // mapping 0
        }
        w.finish()
    }

    fn build_audio_packet(
        channels: u16,
        modified: bool,
        two_modes: bool,
        mode: u32,
        seed: u32,
    ) -> Vec<u8> {
        let mut w = BitWriter::new();
        if !modified {
            w.put(1, 0); // packet type: audio
        }
        if two_modes {
            w.put(1, mode & 1);
        }
        // Floor1 endpoints per channel (nonzero flag = 1, y0 & y1 in 170..235 so output is loud/non-zero).
        let mut s = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        for c in 0..channels as u32 {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223 ^ c);
            let y0 = 175 + ((s >> 16) % 55);
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let y1 = 160 + ((s >> 16) % 60);
            w.put(1, 1);
            w.put(8, y0);
            w.put(8, y1);
        }
        // Residue payload bytes (Vorbis Huffman trees decode any bit sequence cleanly up to EOF).
        for _ in 0..24 {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            w.put(8, (s >> 24) & 0xFF);
        }
        w.finish()
    }

    /// Build a valid Wwise Vorbis `.wem` buffer using a real codebook from `AOTUV603`.
    pub(crate) fn build_synthetic_vorbis_wem(
        channels: u16,
        sample_rate: u32,
        bs0_exp: u8,
        bs1_exp: u8,
        modes: &[u32],
        num_samples_override: Option<u32>,
        loop_points: Option<(u32, u32)>,
        akd_gain: Option<f32>,
    ) -> Vec<u8> {
        let cb_id = find_vq_codebook_id();
        let modified = bs0_exp != bs1_exp;
        let two_modes = modified;
        let wsetup = build_minimal_wsetup(cb_id, two_modes);

        let mut packets = Vec::with_capacity(modes.len());
        for (i, &m) in modes.iter().enumerate() {
            packets.push(build_audio_packet(
                channels,
                modified,
                two_modes,
                if two_modes { m & 1 } else { 0 },
                (i as u32 + 1) * 97 + 13,
            ));
        }

        // Compute exact raw emitted sample count so callers can override (e.g. trim last packet).
        let mut raw_samples = 0usize;
        for i in 0..modes.len() {
            if i == 0 {
                continue;
            }
            let prev_bf = two_modes && (modes[i - 1] & 1) != 0;
            let cur_bf = two_modes && (modes[i] & 1) != 0;
            let next_bf = if two_modes && i + 1 < modes.len() {
                (modes[i + 1] & 1) != 0
            } else {
                false
            };
            raw_samples += decoded_packet_samples(bs0_exp, bs1_exp, modified, prev_bf, cur_bf, next_bf);
        }
        let num_samples = num_samples_override.unwrap_or(raw_samples as u32);

        let mut data = Vec::new();
        // Setup packet (seek_table_size = 0)
        data.extend_from_slice(&(wsetup.len() as u16).to_le_bytes());
        data.extend_from_slice(&wsetup);
        let audio_offset = data.len() as u32;
        for pkt in &packets {
            data.extend_from_slice(&(pkt.len() as u16).to_le_bytes());
            data.extend_from_slice(pkt);
        }

        // Build fmt chunk (0x42 bytes: 0x12 base + 0x30 Wwise Vorbis extra)
        let mut fmt = vec![0u8; 0x42];
        fmt[0x00..0x02].copy_from_slice(&0xFFFFu16.to_le_bytes());
        fmt[0x02..0x04].copy_from_slice(&channels.to_le_bytes());
        fmt[0x04..0x08].copy_from_slice(&sample_rate.to_le_bytes());
        fmt[0x10..0x12].copy_from_slice(&0x0030u16.to_le_bytes()); // extra_size
        let mask: u32 = if channels == 1 { 0x0004 } else { 0x0003 };
        let layout_raw = (channels as u32) | (1 << 8) | (mask << 12);
        fmt[0x14..0x18].copy_from_slice(&layout_raw.to_le_bytes());
        fmt[0x18..0x1c].copy_from_slice(&num_samples.to_le_bytes());
        fmt[0x28..0x2c].copy_from_slice(&0u32.to_le_bytes()); // seek_table_size
        fmt[0x2c..0x30].copy_from_slice(&audio_offset.to_le_bytes());
        fmt[0x40] = bs0_exp;
        fmt[0x41] = bs1_exp;

        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&0u32.to_le_bytes()); // patched below
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        out.extend_from_slice(&fmt);
        if let Some((ls, le)) = loop_points {
            let mut smpl = vec![0u8; 0x3C];
            smpl[0x1c..0x20].copy_from_slice(&1u32.to_le_bytes()); // loop_count = 1
            smpl[0x28..0x2c].copy_from_slice(&0u32.to_le_bytes()); // loop_type = forward
            smpl[0x2c..0x30].copy_from_slice(&ls.to_le_bytes());
            smpl[0x30..0x34].copy_from_slice(&(le.saturating_sub(1)).to_le_bytes()); // inclusive
            out.extend_from_slice(b"smpl");
            out.extend_from_slice(&(smpl.len() as u32).to_le_bytes());
            out.extend_from_slice(&smpl);
        }
        if let Some(g) = akd_gain {
            out.extend_from_slice(b"akd ");
            out.extend_from_slice(&16u32.to_le_bytes());
            out.extend_from_slice(&g.to_le_bytes());
            out.extend_from_slice(&1.0f32.to_le_bytes());
            out.extend_from_slice(&0.0f32.to_le_bytes());
            out.extend_from_slice(&0.0f32.to_le_bytes());
        }
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        let riff_size = (out.len() - 8) as u32;
        out[4..8].copy_from_slice(&riff_size.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::{build_synthetic_vorbis_wem, codebooks_available};
    use super::*;

    fn assert_samples_bit_exact(got: &[f32], want: &[f32], label: &str) {
        assert_eq!(got.len(), want.len(), "{label}: length mismatch");
        for (i, (&a, &b)) in got.iter().zip(want).enumerate() {
            assert_eq!(
                a.to_bits(),
                b.to_bits(),
                "{label}: sample {i} differs ({a} vs {b})"
            );
        }
    }

    #[test]
    fn vorbis_stream_matches_full_decode_chunks_skip_seek_and_loop() {
        if !codebooks_available() {
            return;
        }
        // Build a 140-packet stereo Wwise Vorbis stream crossing the 64-packet checkpoint stride
        // with mixed short (64) and long (256) windows (modified packets), plus a trimmed tail.
        let pattern = [0u32, 1, 1, 0, 0, 1, 0, 1, 1, 1, 0, 0, 0, 1];
        let modes: Vec<u32> = (0..140).map(|i| pattern[i % pattern.len()]).collect();
        let wem_full = build_synthetic_vorbis_wem(2, 48_000, 6, 8, &modes, None, None, Some(1.0));
        let full_parsed = Wem::parse(&wem_full).unwrap();
        let raw_frames = full_parsed.vorbis.as_ref().unwrap().num_samples;
        let trimmed_frames = raw_frames - 37; // trim inside final packet
        let loop_start = 1337u32;
        let loop_end = raw_frames - 500;
        let wem_bytes: Arc<[u8]> = Arc::from(build_synthetic_vorbis_wem(
            2,
            48_000,
            6,
            8,
            &modes,
            Some(trimmed_frames),
            Some((loop_start, loop_end)),
            Some(1.25),
        ));

        for floor in [FloorSynthesis::AkAvx2, FloorSynthesis::Libvorbis] {
            let reference = crate::codec::decode_wem_with(&wem_bytes, floor).unwrap();
            assert_eq!(reference.channels, 2);
            assert_eq!(reference.sample_rate, 48_000);
            assert_eq!(reference.samples.len(), trimmed_frames as usize * 2);
            let peak = reference.samples.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
            assert!(peak > 1e-4, "synthetic Vorbis fixture must produce non-zero audio (peak={peak})");
            assert!(reference.samples.iter().all(|x| x.is_finite()));

            // 1. Chunked interleaved reads with odd sizes (1, 7, 137, 1024 frames).
            let mut stream = VorbisStream::with_floor(wem_bytes.clone(), floor).unwrap();
            assert_eq!(stream.sample_rate(), 48_000);
            assert_eq!(stream.channels(), 2);
            assert_eq!(stream.total_frames(), trimmed_frames as usize);
            assert_eq!(stream.loop_points(), Some((loop_start, loop_end)));
            assert_eq!(stream.akd_gain(), 1.25);

            for &chunk_frames in &[1usize, 7, 137, 1024] {
                stream.reset();
                assert_eq!(stream.position(), 0);
                let mut got = Vec::new();
                let mut buf = vec![0.0f32; chunk_frames * 2];
                loop {
                    let n = stream.pull(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    got.extend_from_slice(&buf[..n * 2]);
                }
                assert!(stream.is_eof());
                assert_eq!(stream.position(), trimmed_frames as usize);
                assert_samples_bit_exact(&got, &reference.samples, &format!("{floor:?} chunk={chunk_frames}"));
            }

            // 2. Mixed-size planar reads across packet boundaries.
            stream.reset();
            let mut planar_out = vec![vec![0.0f32; trimmed_frames as usize]; 2];
            let mut off = 0usize;
            for (i, &sz) in [1usize, 7, 137, 1024, 3, 65, 512, 19].iter().cycle().enumerate() {
                let n = stream.pull_planar(&mut planar_out, off, sz.min(trimmed_frames as usize - off)).unwrap();
                if n == 0 {
                    break;
                }
                off += n;
                if i > trimmed_frames as usize + 10 {
                    panic!("pull_planar stalled");
                }
            }
            assert_eq!(off, trimmed_frames as usize);
            let mut interleaved_from_planar = Vec::with_capacity(reference.samples.len());
            for f in 0..trimmed_frames as usize {
                interleaved_from_planar.push(planar_out[0][f]);
                interleaved_from_planar.push(planar_out[1][f]);
            }
            assert_samples_bit_exact(&interleaved_from_planar, &reference.samples, &format!("{floor:?} planar"));

            // 3. Random/backward/forward/in-packet seeks (including past checkpoint stride).
            for &target in &[
                0usize,
                1,
                31,
                32,
                33,
                137,
                loop_start as usize,
                5000,
                5010, // inside same buffered packet
                5002, // backward inside same buffered packet
                trimmed_frames as usize - 1,
                trimmed_frames as usize - 200,
                4096,
                trimmed_frames as usize,
                trimmed_frames as usize + 50,
            ] {
                stream.seek(target).unwrap();
                let clamped = target.min(trimmed_frames as usize);
                assert_eq!(stream.position(), clamped);
                let mut buf = vec![0.0f32; 311 * 2];
                let n = stream.pull(&mut buf).unwrap();
                let want_n = 311.min(trimmed_frames as usize - clamped);
                assert_eq!(n, want_n, "{floor:?} seek={target}");
                assert_samples_bit_exact(
                    &buf[..n * 2],
                    &reference.samples[clamped * 2..(clamped + want_n) * 2],
                    &format!("{floor:?} seek={target}"),
                );
            }

            // 4. advance() / skip() (small in-packet, medium 1-packet, and large multi-packet skips).
            stream.reset();
            let mut cursor = 0usize;
            for &skip_n in &[5usize, 13, 180, 3500, 1, 2000, 100_000] {
                let skipped = stream.advance(skip_n).unwrap();
                let want_skip = skip_n.min(trimmed_frames as usize - cursor);
                assert_eq!(skipped, want_skip, "{floor:?} advance({skip_n})");
                cursor += skipped;
                assert_eq!(stream.position(), cursor);
                let mut buf = vec![0.0f32; 43 * 2];
                let n = stream.pull(&mut buf).unwrap();
                let want_n = 43.min(trimmed_frames as usize - cursor);
                assert_samples_bit_exact(
                    &buf[..n * 2],
                    &reference.samples[cursor * 2..(cursor + want_n) * 2],
                    &format!("{floor:?} after advance({skip_n})"),
                );
                cursor += n;
            }

            // 5. Looping via `pull_looped` across 3 full iterations with odd read sizes.
            stream.reset();
            let ls = loop_start as usize;
            let le = loop_end as usize;
            let loop_len = le - ls;
            let total_want_frames = le + loop_len * 2 + 123;
            let mut got_loop = Vec::with_capacity(total_want_frames * 2);
            let mut rem = total_want_frames;
            let mut sizes = [137usize, 1, 7, 1024].into_iter().cycle();
            while rem > 0 {
                let take = sizes.next().unwrap().min(rem);
                let mut buf = vec![0.0f32; take * 2];
                let n = stream.pull_looped(&mut buf, ls, le).unwrap();
                assert_eq!(n, take);
                got_loop.extend_from_slice(&buf[..n * 2]);
                rem -= n;
            }
            let mut want_loop = Vec::with_capacity(total_want_frames * 2);
            let mut src_f = 0usize;
            for _ in 0..total_want_frames {
                want_loop.push(reference.samples[src_f * 2]);
                want_loop.push(reference.samples[src_f * 2 + 1]);
                src_f += 1;
                if src_f == le {
                    src_f = ls;
                }
            }
            assert_samples_bit_exact(&got_loop, &want_loop, &format!("{floor:?} pull_looped"));
        }
    }

    #[test]
    fn vorbis_stream_unmodified_packets_and_threshold() {
        if !codebooks_available() {
            return;
        }
        // Equal blocksize exponents (bs0 == bs1 == 7 -> 128) exercise unmodified packet framing.
        let modes = vec![0u32; 40];
        let bytes: Arc<[u8]> = Arc::from(build_synthetic_vorbis_wem(1, 44_100, 7, 7, &modes, None, None, None));
        let wem = Wem::parse(&bytes).unwrap();
        assert!(!should_stream_vorbis(&wem), "small clip should stay buffered");

        let reference = crate::codec::decode_wem(&bytes).unwrap();
        let mut stream = VorbisStream::new(bytes).unwrap();
        let mut got = Vec::new();
        let mut buf = [0.0f32; 17];
        loop {
            let n = stream.pull(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        assert_samples_bit_exact(&got, &reference.samples, "unmodified sequential");
        stream.seek(700).unwrap();
        let mut tail = vec![0.0f32; 250];
        let n = stream.pull(&mut tail).unwrap();
        assert_samples_bit_exact(&tail[..n], &reference.samples[700..700 + n], "unmodified seek");

        // Large stereo track (> STREAM_VORBIS_FRAME_THRESHOLD) triggers streaming, unless truncated.
        let mut large_wem = wem.clone();
        large_wem.channels = 2;
        large_wem.vorbis.as_mut().unwrap().num_samples = (STREAM_VORBIS_FRAME_THRESHOLD + 1) as u32;
        assert!(should_stream_vorbis(&large_wem));
        large_wem.truncated = true;
        assert!(!should_stream_vorbis(&large_wem));
    }
}
