//! Sample descriptions for unencrypted MPEG audio and video, including
//! MPEG-4 descriptors (ISO/IEC 14496-1) and AVC/HEVC configuration records
//! (ISO/IEC 14496-15). MF video samples and sequence headers use Annex B.

use super::{Boxes, Hr, Kind, Reader, E_OUTOFMEMORY, INVALID, UNSUPPORTED};

pub(in crate::misc::mf::wave_source) enum Codec {
    Audio {
        format: Vec<u8>,
        swap: usize,
        block: Option<u32>,
    },
    Video(Video),
}

pub(in crate::misc::mf::wave_source) struct Video {
    pub width: u16,
    pub height: u16,
    pub hevc: bool,
    pub sequence: Vec<u8>,
    pub aspect: Option<(u32, u32)>,
    nal_size: u8,
}

impl Codec {
    pub fn pcm_block(&self) -> Option<u32> {
        match self {
            Self::Audio { block, .. } => *block,
            Self::Video(_) => None,
        }
    }

    pub fn is_video(&self) -> bool {
        matches!(self, Self::Video(_))
    }
}

fn descriptor<'a>(r: &mut Reader<'a>, expected: u8) -> Hr<Reader<'a>> {
    if r.byte()? != expected {
        return Err(UNSUPPORTED);
    }
    let mut size = 0usize;
    for _ in 0..4 {
        let n = r.byte()?;
        size = size * 128 + usize::from(n & 127);
        if n & 128 == 0 {
            return Ok(Reader(r.take(size)?));
        }
    }
    Err(INVALID)
}

fn aac(esds: &[u8]) -> Hr<Codec> {
    let mut desc = Reader(esds);
    desc.skip(4)?;
    let mut es = descriptor(&mut desc, 3)?;
    es.skip(2)?;
    let flags = es.byte()?;
    if flags & 0x80 != 0 {
        es.skip(2)?;
    }
    if flags & 0x40 != 0 {
        let n = es.byte()?;
        es.skip(usize::from(n))?;
    }
    if flags & 0x20 != 0 {
        es.skip(2)?;
    }
    let mut config = descriptor(&mut es, 4)?;
    if !matches!(config.byte()?, 0x40 | 0x66..=0x68) {
        return Err(UNSUPPORTED);
    }
    if config.byte()? >> 2 != 5 {
        return Err(INVALID);
    }
    config.skip(7)?; // bufferSizeDB + maxBitrate
    let avg_rate = config.dword()? / 8;
    let mut decoder = descriptor(&mut config, 5)?;
    let asc = decoder.0;
    let flags = decoder.word()?;
    let object = flags >> 11;
    let index = ((flags >> 7) & 15) as usize;
    let channels = match (flags >> 3) & 15 {
        n @ 1..=6 => n,
        7 => 8,
        _ => return Err(UNSUPPORTED),
    };
    const RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    let rate = *RATES.get(index).ok_or(UNSUPPORTED)?;
    if !matches!(object, 2 | 5 | 29) {
        return Err(UNSUPPORTED);
    }
    let size = u16::try_from(asc.len() + 12).map_err(|_| INVALID)?;
    let mut format = vec![0u8; 30];
    format[..2].copy_from_slice(&0x1610u16.to_le_bytes());
    format[2..4].copy_from_slice(&channels.to_le_bytes());
    format[4..8].copy_from_slice(&rate.to_le_bytes());
    format[8..12].copy_from_slice(&avg_rate.to_le_bytes());
    format[12] = 1;
    format[16..18].copy_from_slice(&size.to_le_bytes());
    format[20] = 0xfe; // HEAACWAVEINFO with raw access units
    format.extend_from_slice(asc);
    Ok(Codec::Audio {
        format,
        swap: 0,
        block: None,
    })
}

fn pcm(rate: u32, channels: u16, bits: u16, float: bool, big_endian: bool) -> Hr<Codec> {
    if rate == 0
        || channels == 0
        || !matches!(bits, 8 | 16 | 24 | 32 | 64)
        || (float && !matches!(bits, 32 | 64))
        || (!float && bits == 64)
    {
        return Err(UNSUPPORTED);
    }
    let bytes = bits / 8;
    let block = channels.checked_mul(bytes).ok_or(INVALID)?;
    let avg = rate.checked_mul(u32::from(block)).ok_or(INVALID)?;
    let mut format = vec![0u8; 18];
    format[0] = if float { 3 } else { 1 };
    format[2..4].copy_from_slice(&channels.to_le_bytes());
    format[4..8].copy_from_slice(&rate.to_le_bytes());
    format[8..12].copy_from_slice(&avg.to_le_bytes());
    format[12..14].copy_from_slice(&block.to_le_bytes());
    format[14..16].copy_from_slice(&bits.to_le_bytes());
    let swap = if big_endian && bytes > 1 {
        usize::from(bytes)
    } else {
        0
    };
    Ok(Codec::Audio {
        format,
        swap,
        block: Some(u32::from(block)),
    })
}

// QuickTime Sound Sample Description v1 stores the actual integer/float
// width in the format identifier. The old sampleSize field may remain 16.
fn extended_pcm(kind: Kind, rate: u32, channels: u16, mut r: Reader<'_>) -> Hr<Codec> {
    let (bits, float) = match &kind {
        b"in24" => (24, false),
        b"in32" => (32, false),
        b"fl32" => (32, true),
        b"fl64" => (64, true),
        _ => return Err(UNSUPPORTED),
    };
    let width = u32::from(bits / 8);
    if r.dword()? != 1 || r.dword()? != width || r.dword()? != width * u32::from(channels) {
        return Err(UNSUPPORTED);
    }
    r.skip(4)?;
    let extensions = Boxes::parse(r.0)?;
    let wave = extensions.children(b"wave")?;
    if wave.one(b"frma")? != kind {
        return Err(INVALID);
    }
    let big = match wave.one(b"enda")? {
        [0, 0] => true,
        [0, 1] => false,
        _ => return Err(INVALID),
    };
    pcm(rate, channels, bits, float, big)
}

fn audio(kind: Kind, mut r: Reader<'_>) -> Hr<Codec> {
    let version = r.word()?;
    r.skip(6)?;
    let channels = r.word()?;
    let bits = r.word()?;
    r.skip(4)?;
    let rate = r.dword()? >> 16;
    if version == 2 && kind == *b"lpcm" {
        if r.dword()? != 72 {
            return Err(UNSUPPORTED);
        }
        let rate = f64::from_bits(r.qword()?);
        if !rate.is_finite() || rate <= 0.0 || rate.fract() != 0.0 || rate > u32::MAX as f64 {
            return Err(INVALID);
        }
        let channels = u16::try_from(r.dword()?).map_err(|_| INVALID)?;
        r.skip(4)?;
        let bits = u16::try_from(r.dword()?).map_err(|_| INVALID)?;
        let flags = r.dword()?;
        let packet = r.dword()?;
        let frames = r.dword()?;
        if flags & 0x38 != 8
            || (flags & 1 == 0 && (flags & 4 != 0) != (bits > 8))
            || frames != 1
            || packet != u32::from(bits / 8) * u32::from(channels)
        {
            return Err(UNSUPPORTED);
        }
        return pcm(rate as u32, channels, bits, flags & 1 != 0, flags & 2 != 0);
    }
    match version {
        0 => (),
        1 if matches!(&kind, b"in24" | b"in32" | b"fl32" | b"fl64") => {
            return extended_pcm(kind, rate, channels, r);
        }
        1 => r.skip(16)?,
        _ => return Err(UNSUPPORTED),
    }
    match &kind {
        b"mp4a" => {
            let extensions = Boxes::parse(r.0)?;
            if let Some(wave) = extensions.optional(b"wave")? {
                aac(Boxes::parse(wave)?.one(b"esds")?)
            } else {
                aac(extensions.one(b"esds")?)
            }
        }
        b"sowt" if bits == 16 => pcm(rate, channels, bits, false, false),
        b"twos" if bits == 16 => pcm(rate, channels, bits, false, true),
        b"raw " if bits == 8 => pcm(rate, channels, bits, false, false),
        _ => Err(UNSUPPORTED),
    }
}

fn parameter(r: &mut Reader<'_>, sequence: &mut Vec<u8>, hevc: bool, expected: u8) -> Hr<()> {
    let len = usize::from(r.word()?);
    let bytes = r.take(len)?;
    let kind = nal_type(bytes, hevc)?;
    if kind != expected {
        return Err(INVALID);
    }
    sequence.extend_from_slice(&[0, 0, 0, 1]);
    sequence.extend_from_slice(bytes);
    Ok(())
}

fn nal_type(nal: &[u8], hevc: bool) -> Hr<u8> {
    let first = *nal.first().ok_or(INVALID)?;
    if first & 0x80 != 0 || (hevc && nal.len() < 2) {
        return Err(INVALID);
    }
    Ok(if hevc { (first >> 1) & 63 } else { first & 31 })
}

fn sequence(config: &[u8], hevc: bool) -> Hr<(u8, Vec<u8>)> {
    let mut r = Reader(config);
    if r.byte()? != 1 {
        return Err(UNSUPPORTED);
    }
    let mut out = Vec::new();
    let size;
    if hevc {
        r.skip(20)?;
        size = (r.byte()? & 3) + 1;
        let mut sets = 0;
        for _ in 0..r.byte()? {
            let kind = r.byte()? & 63;
            for _ in 0..r.word()? {
                if matches!(kind, 32..=34) {
                    parameter(&mut r, &mut out, true, kind)?;
                    sets |= 1 << (kind - 32);
                } else {
                    let len = usize::from(r.word()?);
                    r.skip(len)?;
                }
            }
        }
        if sets != 7 {
            return Err(UNSUPPORTED);
        }
    } else {
        r.skip(3)?;
        size = (r.byte()? & 3) + 1;
        for kind in [7, 8] {
            let count = if kind == 7 { r.byte()? & 31 } else { r.byte()? };
            if count == 0 {
                return Err(UNSUPPORTED);
            }
            for _ in 0..count {
                parameter(&mut r, &mut out, false, kind)?;
            }
        }
    }
    if size == 3 {
        return Err(INVALID);
    }
    Ok((size, out))
}

fn video(kind: Kind, mut r: Reader<'_>) -> Hr<Codec> {
    let hevc = match &kind {
        b"avc1" | b"avc3" => false,
        b"hvc1" | b"hev1" => true,
        _ => return Err(UNSUPPORTED),
    };
    r.skip(16)?;
    let width = r.word()?;
    let height = r.word()?;
    if width == 0 || height == 0 {
        return Err(INVALID);
    }
    r.skip(50)?;
    let extensions = Boxes::parse(r.0)?;
    let (nal_size, sequence) =
        sequence(extensions.one(if hevc { b"hvcC" } else { b"avcC" })?, hevc)?;
    let aspect = if let Some(pasp) = extensions.optional(b"pasp")? {
        let mut p = Reader(pasp);
        let num = p.dword()?;
        let den = p.dword()?;
        if num == 0 || den == 0 {
            return Err(INVALID);
        }
        Some((num, den))
    } else {
        None
    };
    Ok(Codec::Video(Video {
        width,
        height,
        hevc,
        sequence,
        nal_size,
        aspect,
    }))
}

impl Video {
    pub fn annex_b(&self, bytes: &[u8], clean: bool) -> Hr<Vec<u8>> {
        let mut r = Reader(bytes);
        let mut out = Vec::new();
        out.try_reserve(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
        let mut in_band = false;
        while !r.0.is_empty() {
            let len = match self.nal_size {
                1 => u32::from(r.byte()?),
                2 => u32::from(r.word()?),
                _ => r.dword()?,
            };
            let nal = r.take(len as usize)?;
            let kind = nal_type(nal, self.hevc)?;
            in_band |= if self.hevc {
                matches!(kind, 32..=34)
            } else {
                matches!(kind, 7 | 8)
            };
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
        }
        if out.is_empty() {
            return Err(INVALID);
        }
        // Supply out-of-band parameter sets at random-access points when
        // the bitstream does not already contain its own configuration.
        if clean && !in_band {
            let mut packet = self.sequence.clone();
            packet.extend_from_slice(&out);
            return Ok(packet);
        }
        Ok(out)
    }
}

pub(super) fn read_description(bytes: &[u8], video_track: bool) -> Hr<Codec> {
    let mut description = Reader(bytes);
    description.skip(4)?;
    if description.dword()? != 1 {
        return Err(UNSUPPORTED);
    }
    let entries = Boxes::parse(description.0)?;
    let [entry] = entries.0.as_slice() else {
        return Err(INVALID);
    };
    let mut r = Reader(entry.data);
    r.skip(6)?;
    if r.word()? != 1 {
        return Err(UNSUPPORTED);
    }
    if video_track {
        video(entry.kind, r)
    } else {
        audio(entry.kind, r)
    }
}
