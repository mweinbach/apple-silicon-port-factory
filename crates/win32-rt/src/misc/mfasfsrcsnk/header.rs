//! File Properties, Header Extension and Data Object fields follow the
//! Microsoft ASF Specification 01.20.05 sections 3.2, 3.4 and 5.1.

use crate::com::{guid, Guid};
use crate::misc::mferror::{MF_E_ASF_INVALIDDATA, MF_E_INVALIDREQUEST};
use crate::misc::wmasf::{build_asf_header_bytes, ASF_DATA_OBJECT, ASF_HEADER_EXTENSION_OBJECT};
use crate::types::HRESULT;

const RESERVED: Guid = guid("abd3d211-a9ba-11cf-8ee6-00c00c205365");
pub(super) const PADDING: Guid = guid("1806d474-cadf-4509-a4ba-9aabcb96aae8");
pub(super) const MAX_HEADER: usize = 10 * 1024 * 1024;
pub(super) const DATA_HEADER: usize = 50;

// Section 3.17. A file writer can generate its placeholder before indexing
// any packets and overwrite it at End. Reserve the largest Index Parameters
// Object we support (one index specifier per stream) plus a padding header.
// This keeps every packet at its original offset, including packet zero.
pub(super) fn index_reservation(streams: usize) -> usize {
    24 + 30 + streams * 4
}

pub(super) struct Stream {
    pub number: u16,
    pub kind: Guid,
    pub data: Vec<u8>,
    pub bitrate: u32,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Stats {
    pub packets: u64,
    pub duration: u64,
    pub max_bitrate: u32,
}

pub(super) struct Header {
    pub bytes: Vec<u8>,
    pub file_id: Guid,
    pub packet_size: u32,
    bitrate: u32,
}

impl Header {
    pub(super) fn new(
        file_id: Guid,
        streams: &[Stream],
        packet_size: u32,
    ) -> Result<Self, HRESULT> {
        if streams.is_empty() || streams.len() > 127 {
            return Err(MF_E_INVALIDREQUEST);
        }
        let reserve = index_reservation(streams.len());
        let mut bitrate = 0u32;
        let mut total = 30 + 104 + 46 + reserve;
        let mut specs = Vec::with_capacity(streams.len());
        for s in streams {
            if s.data.len() > MAX_HEADER {
                return Err(MF_E_ASF_INVALIDDATA);
            }
            total += 78 + s.data.len();
            if total > MAX_HEADER {
                return Err(MF_E_ASF_INVALIDDATA);
            }
            bitrate = bitrate.checked_add(s.bitrate).ok_or(MF_E_ASF_INVALIDDATA)?;
            specs.push((s.number, s.kind, s.data.as_slice()));
        }
        let mut bytes =
            build_asf_header_bytes(file_id, 0, packet_size, packet_size, bitrate, &specs);
        bytes.extend_from_slice(&PADDING.to_bytes());
        bytes.extend_from_slice(&(reserve as u64).to_le_bytes());
        bytes.resize(bytes.len() + reserve - 24, 0);
        // Every header includes one extension object, even without optional metadata.
        bytes.extend_from_slice(&ASF_HEADER_EXTENSION_OBJECT.to_bytes());
        bytes.extend_from_slice(&46u64.to_le_bytes());
        bytes.extend_from_slice(&RESERVED.to_bytes());
        bytes.extend_from_slice(&6u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let count = streams.len() as u32 + 3;
        bytes[16..24].copy_from_slice(&(total as u64).to_le_bytes());
        bytes[24..28].copy_from_slice(&count.to_le_bytes());
        Ok(Self {
            bytes,
            file_id,
            packet_size,
            bitrate,
        })
    }

    pub(super) fn finish(
        &mut self,
        stats: Stats,
        streaming: bool,
    ) -> Result<[u8; DATA_HEADER], HRESULT> {
        let mut data = [0; DATA_HEADER];
        data[..16].copy_from_slice(&ASF_DATA_OBJECT.to_bytes());
        data[24..40].copy_from_slice(&self.file_id.to_bytes());
        data[48..].copy_from_slice(&[1, 1]);
        let (packets, duration, file_size, data_size, flags) = if streaming {
            // Broadcast files cannot be patched at the end of a stream.
            (0u64, 0u64, 0u64, DATA_HEADER as u64, 1u32)
        } else {
            let payload = stats
                .packets
                .checked_mul(self.packet_size as u64)
                .ok_or(MF_E_ASF_INVALIDDATA)?;
            let data_size = payload
                .checked_add(DATA_HEADER as u64)
                .ok_or(MF_E_ASF_INVALIDDATA)?;
            let file_size = data_size
                .checked_add(self.bytes.len() as u64)
                .ok_or(MF_E_ASF_INVALIDDATA)?;
            (stats.packets, stats.duration, file_size, data_size, 2)
        };
        self.bytes[70..78].copy_from_slice(&file_size.to_le_bytes());
        self.bytes[86..94].copy_from_slice(&packets.to_le_bytes());
        self.bytes[94..102].copy_from_slice(&duration.to_le_bytes());
        self.bytes[102..110].copy_from_slice(&duration.to_le_bytes());
        self.bytes[118..122].copy_from_slice(&flags.to_le_bytes());
        self.bytes[130..134].copy_from_slice(&stats.max_bitrate.max(self.bitrate).to_le_bytes());
        data[16..24].copy_from_slice(&data_size.to_le_bytes());
        data[40..48].copy_from_slice(&packets.to_le_bytes());
        Ok(data)
    }
}
