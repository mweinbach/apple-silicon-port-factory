//! Frame index for seekable MPEG Layer III and ADTS streams. Preserve the
//! compressed frames verbatim for downstream decoders and passthrough sinks.
//! ISO/IEC 11172-3 and 13818-3 define the MPEG header and bit reservoir.
//! ISO/IEC 13818-7 and 14496-3 define the ADTS fixed and variable headers.

use super::{
    read_at, AudioFile, Layout, Packet, MF_E_INVALID_FILE_FORMAT, MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
};
use crate::misc::mp3dmod::parse_mpeg_frame_header;
use crate::types::{E_OUTOFMEMORY, HRESULT};
use std::ffi::c_void;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Codec {
    Mp3,
    Adts { rate_index: u8, configuration: u8 },
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Format {
    codec: Codec,
    rate: u32,
    channels: u16,
    samples: u16,
}

struct Entry {
    offset: u64,
    length: u16,
    clean: bool,
}

pub(super) struct Index {
    packets: Vec<Entry>,
    samples_per_packet: u64,
}

impl Index {
    pub(super) fn seek(&self, frame: u64) -> u64 {
        let mut index = (frame / self.samples_per_packet) as usize;
        // MPEG Layer III packets can reference the preceding bit reservoir.
        // Start at the most recent independently decodable frame.
        while index > 0 && !self.packets[index].clean {
            index -= 1;
        }
        index as u64 * self.samples_per_packet
    }

    pub(super) fn packet(&self, frame: u64) -> Packet {
        let entry = &self.packets[(frame / self.samples_per_packet) as usize];
        Packet {
            frames: self.samples_per_packet,
            offset: entry.offset,
            length: u32::from(entry.length),
            clean: entry.clean,
        }
    }
}

// Read sequential windows rather than dispatching guest COM methods for
// every packet header, without retaining the file payload after indexing.
struct Window {
    start: u64,
    data: Vec<u8>,
}

impl Window {
    unsafe fn header(
        &mut self,
        stream: *mut c_void,
        length: u64,
        offset: u64,
    ) -> Result<&[u8], HRESULT> {
        // Include the first frame's optional Xing or VBRI identifier.
        let needed = (length - offset).min(44) as usize;
        let local = (offset - self.start) as usize;
        if self.data.len().saturating_sub(local) < needed {
            self.start = offset;
            self.data.resize((length - offset).min(65_536) as usize, 0);
            read_at(stream, offset, &mut self.data)?;
        }
        let index = (offset - self.start) as usize;
        Ok(&self.data[index..index + needed])
    }
}

fn id3_size(header: &[u8]) -> Result<u64, HRESULT> {
    if header.len() < 10 || !matches!(header[3], 2..=4) || header[4] == 0xff {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    // ID3v2 tag sizes are syncsafe integers. The optional v2.4 footer
    // and the ten-byte header are excluded from the declared size.
    let mut size = 0u64;
    for &byte in &header[6..10] {
        if byte & 0x80 != 0 {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        size = (size << 7) | u64::from(byte);
    }
    let footer = header[3] == 4 && header[5] & 0x10 != 0;
    Ok(size + if footer { 20 } else { 10 })
}

fn mp3_header(header: &[u8]) -> Result<(Format, u16, bool, u32), HRESULT> {
    let parsed = parse_mpeg_frame_header(header).ok_or(MF_E_INVALID_FILE_FORMAT)?;
    let length = u16::try_from(parsed.frame_bytes).map_err(|_| MF_E_INVALID_FILE_FORMAT)?;
    let info = Format {
        codec: Codec::Mp3,
        rate: parsed.sample_rate,
        channels: parsed.channels,
        samples: parsed.samples_per_frame as u16,
    };
    let side = if header[1] & 1 != 0 { 4 } else { 6 }; // CRC protection
    let mpeg1 = header[1] & 0x18 == 0x18;
    // main_data_begin occupies 9 bits for MPEG-1 and 8 for MPEG-2/2.5.
    if header.len() < side + 2 {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let clean = header[side] == 0 && (!mpeg1 || header[side + 1] & 0x80 == 0);
    Ok((info, length, clean, parsed.bitrate_kbps * 125))
}

fn is_seek_header(header: &[u8], info: Format) -> bool {
    // The Xing/Info seek table occupies a metadata frame after the
    // fixed-length side information. VBRI uses a fixed offset instead.
    let offset = match (info.samples == 1152, info.channels == 1) {
        (true, false) => 36,
        (false, true) => 13,
        _ => 21,
    };
    matches!(header.get(offset..offset + 4), Some(b"Xing" | b"Info"))
        || header.get(36..42) == Some(b"VBRI\0\x01")
}

fn adts_header(header: &[u8]) -> Result<(Format, u16, bool, u32), HRESULT> {
    const RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    if header.len() < 7 {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let rate_index = (header[2] >> 2) & 15;
    let rate = *RATES
        .get(rate_index as usize)
        .ok_or(MF_E_INVALID_FILE_FORMAT)?;
    let configuration = ((header[2] & 1) << 2) | (header[3] >> 6);
    // The native MF AAC decoder requires a single raw_data_block per
    // ADTS packet. Configuration zero needs an in-band program config.
    if header[2] >> 6 != 1 || header[6] & 3 != 0 || configuration == 0 {
        log::warn!(target: "mf", "ADTS source requires AAC-LC, one raw block per frame and an explicit channel configuration");
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    let size =
        (u16::from(header[3] & 3) << 11) | (u16::from(header[4]) << 3) | u16::from(header[5] >> 5);
    let header_len = if header[1] & 1 == 0 { 9 } else { 7 };
    if size <= header_len {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let info = Format {
        codec: Codec::Adts {
            rate_index,
            configuration,
        },
        rate,
        channels: if configuration == 7 {
            8
        } else {
            u16::from(configuration)
        },
        samples: 1024,
    };
    Ok((info, size, true, 0))
}

impl Format {
    fn wave_format(self, bytes_per_second: u32, block_size: u16) -> Vec<u8> {
        let mut fmt = vec![0u8; 30];
        fmt[2..4].copy_from_slice(&self.channels.to_le_bytes());
        fmt[4..8].copy_from_slice(&self.rate.to_le_bytes());
        fmt[8..12].copy_from_slice(&bytes_per_second.to_le_bytes());
        fmt[12] = 1; // compressed audio nBlockAlign
        match self.codec {
            Codec::Mp3 => {
                fmt[0] = 0x55; // WAVE_FORMAT_MPEGLAYER3
                fmt[16] = 12;
                fmt[18] = 1; // MPEGLAYER3_ID_MPEG
                fmt[24..26].copy_from_slice(&block_size.to_le_bytes());
                fmt[26] = 1; // nFramesPerBlock
            }
            Codec::Adts {
                rate_index,
                configuration,
            } => {
                fmt[..2].copy_from_slice(&0x1610u16.to_le_bytes()); // WAVE_FORMAT_MPEG_HEAAC
                fmt[16] = 14;
                fmt[18] = 1; // HEAACWAVEINFO.wPayloadType = ADTS
                fmt[20] = 0xfe; // audioProfileLevelIndication unspecified
                                // AudioSpecificConfig with audioObjectType = AAC-LC.
                fmt.push(0x10 | (rate_index >> 1));
                fmt.push((rate_index << 7) | (configuration << 3));
            }
        }
        fmt
    }
}

pub(super) unsafe fn parse(stream: *mut c_void, length: u64) -> Result<AudioFile, HRESULT> {
    let mut window = Window {
        start: 0,
        data: Vec::new(),
    };
    let mut packets = Vec::new();
    let mut format = None;
    let mut offset = 0;
    let mut payload = 0u64;
    let mut peak = 0u16;
    let mut has_seek_header = false;
    let mut constant_rate = None;
    while offset < length {
        let h = window.header(stream, length, offset)?;
        let remaining = length - offset;
        if packets.is_empty() && h.starts_with(b"ID3") {
            let size = id3_size(h)?;
            if size > remaining {
                return Err(MF_E_INVALID_FILE_FORMAT);
            }
            offset += size;
            continue;
        }
        if !packets.is_empty() && remaining == 128 && h.starts_with(b"TAG") {
            break; // trailing ID3v1 tag
        }
        let (info, size, clean, byte_rate) = match h {
            [0xff, second, ..] if second & 0xe6 == 0xe2 => mp3_header(h)?,
            [0xff, second, ..] if second & 0xf6 == 0xf0 => adts_header(h)?,
            _ if packets.is_empty() => return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE),
            _ => return Err(MF_E_INVALID_FILE_FORMAT),
        };
        if u64::from(size) > remaining {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        if packets.is_empty()
            && !has_seek_header
            && info.codec == Codec::Mp3
            && is_seek_header(&h[..h.len().min(usize::from(size))], info)
        {
            has_seek_header = true;
            offset += u64::from(size);
            continue;
        }
        if has_seek_header && info.codec != Codec::Mp3 {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        if format.is_some_and(|prev| prev != info) {
            log::warn!(target: "mf", "MPEG audio format changes within an elementary stream are unsupported");
            return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
        }
        format = Some(info);
        peak = peak.max(size);
        if *constant_rate.get_or_insert(byte_rate) != byte_rate {
            constant_rate = Some(0);
        }
        packets.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        packets.push(Entry {
            offset,
            length: size,
            clean,
        });
        offset += u64::from(size);
        payload += u64::from(size);
    }
    let info = format.ok_or(MF_E_INVALID_FILE_FORMAT)?;
    let samples_per_packet = u64::from(info.samples);
    let frame_count = (packets.len() as u64)
        .checked_mul(samples_per_packet)
        .ok_or(MF_E_INVALID_FILE_FORMAT)?;
    let byte_rate = match constant_rate {
        Some(n) if n != 0 => n,
        _ => ((payload as u128 * u128::from(info.rate)) / u128::from(frame_count)) as u32,
    };
    let mime = if info.codec == Codec::Mp3 {
        "audio/mpeg"
    } else {
        "audio/aac"
    };
    Ok(AudioFile {
        format: info.wave_format(byte_rate, peak),
        file_length: length,
        frame_count,
        sample_rate: u64::from(info.rate),
        mime,
        layout: Layout::Packets(Index {
            packets,
            samples_per_packet,
        }),
    })
}
