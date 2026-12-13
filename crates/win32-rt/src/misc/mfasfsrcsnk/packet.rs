//! ASF Data Packets. Microsoft ASF Specification 01.20.05, section 5.2.
//! The fixed-size writer emits one payload per packet. The reader also
//! handles multiple and compressed payloads, including split media objects.
//! https://learn.microsoft.com/windows/win32/medfound/generating-new-asf-data-packets

use crate::misc::mferror::{MF_E_ASF_INVALIDDATA, MF_E_ASF_OPAQUEPACKET, MF_E_INVALIDSTREAMNUMBER};
use crate::types::{E_OUTOFMEMORY, HRESULT};
use std::collections::HashMap;

type Hr<T> = Result<T, HRESULT>;
const INVALID: HRESULT = MF_E_ASF_INVALIDDATA;
pub(super) const DEFAULT_SIZE: usize = 3200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    pub stream: u16,
    pub clean: bool,
    pub object: u32,
    pub pts_ms: u32,
    pub duration_ms: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Frame {
    pub stamp: Stamp,
    pub bytes: Vec<u8>,
}

pub(super) fn encode(
    stamp: Stamp,
    send_ms: u32,
    payload: &[u8],
    packet_size: usize,
) -> Hr<Vec<Vec<u8>>> {
    if !(1..=127).contains(&stamp.stream) {
        return Err(MF_E_INVALIDSTREAMNUMBER);
    }
    let size = u32::try_from(payload.len()).map_err(|_| INVALID)?;
    if size == 0 || packet_size > u32::MAX as usize {
        return Err(INVALID);
    }
    // Error correction, parsing flags, padding length, send time, duration,
    // stream, object number, offset, replicated data length, size and PTS.
    let wide_padding = packet_size > u16::MAX as usize;
    let header = if wide_padding { 30 } else { 28 };
    let capacity = packet_size
        .checked_sub(header)
        .filter(|n| *n > 0)
        .ok_or(INVALID)?;
    let mut packets = Vec::new();
    let count = payload.len().div_ceil(capacity);
    if count
        .checked_mul(packet_size)
        .is_none_or(|n| n > u32::MAX as usize)
    {
        return Err(E_OUTOFMEMORY);
    }
    packets
        .try_reserve_exact(count)
        .map_err(|_| E_OUTOFMEMORY)?;
    for (i, chunk) in payload.chunks(capacity).enumerate() {
        let mut p = Vec::new();
        p.try_reserve_exact(packet_size)
            .map_err(|_| E_OUTOFMEMORY)?;
        p.extend_from_slice(&[0x82, 0, 0, if wide_padding { 0x18 } else { 0x10 }, 0x5d]);
        let pad = capacity - chunk.len();
        if wide_padding {
            p.extend_from_slice(&(pad as u32).to_le_bytes());
        } else {
            p.extend_from_slice(&(pad as u16).to_le_bytes());
        }
        p.extend_from_slice(&send_ms.to_le_bytes());
        p.extend_from_slice(&stamp.duration_ms.to_le_bytes());
        p.push(stamp.stream as u8 | if stamp.clean { 0x80 } else { 0 });
        p.push(stamp.object as u8);
        p.extend_from_slice(&((i * capacity) as u32).to_le_bytes());
        p.push(8);
        p.extend_from_slice(&size.to_le_bytes());
        p.extend_from_slice(&stamp.pts_ms.to_le_bytes());
        p.extend_from_slice(chunk);
        p.resize(packet_size, 0);
        packets.push(p);
    }
    Ok(packets)
}

struct Input<'a> {
    bytes: &'a [u8],
}

impl<'a> Input<'a> {
    fn take(&mut self, len: usize) -> Hr<&'a [u8]> {
        let value = self.bytes.get(..len).ok_or(INVALID)?;
        self.bytes = &self.bytes[len..];
        Ok(value)
    }

    fn byte(&mut self) -> Hr<u8> {
        Ok(self.take(1)?[0])
    }

    fn field(&mut self, kind: u8) -> Hr<u32> {
        let width = [0, 1, 2, 4][(kind & 3) as usize];
        let mut value = [0; 4];
        value[..width].copy_from_slice(self.take(width)?);
        Ok(u32::from_le_bytes(value))
    }
}

struct Fragment {
    frame: Frame,
    expected: usize,
}

#[derive(Default)]
pub(super) struct Decoder {
    pending: HashMap<u16, Fragment>,
}

impl Decoder {
    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }

    // Never reserve the advertised object size before receiving the actual
    // payload. A corrupt header can advertise an arbitrary DWORD byte count.
    fn append(
        &mut self,
        stamp: Stamp,
        offset: usize,
        size: Option<usize>,
        data: &[u8],
        ready: &mut Vec<Frame>,
    ) -> Hr<()> {
        if data.is_empty() {
            return Err(INVALID);
        }
        if offset == 0 {
            self.pending.insert(
                stamp.stream,
                Fragment {
                    frame: Frame {
                        stamp,
                        bytes: Vec::new(),
                    },
                    expected: size.unwrap_or(data.len()),
                },
            );
        }
        let fragment = self.pending.get_mut(&stamp.stream).ok_or(INVALID)?;
        if fragment.frame.stamp.object != stamp.object
            || fragment.frame.bytes.len() != offset
            || size.is_some_and(|s| {
                s != fragment.expected || stamp.pts_ms != fragment.frame.stamp.pts_ms
            })
            || offset
                .checked_add(data.len())
                .is_none_or(|n| n > fragment.expected)
        {
            return Err(INVALID);
        }
        fragment
            .frame
            .bytes
            .try_reserve(data.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        fragment.frame.bytes.extend_from_slice(data);
        if fragment.frame.bytes.len() == fragment.expected {
            ready.push(self.pending.remove(&stamp.stream).ok_or(INVALID)?.frame);
        }
        Ok(())
    }

    pub(super) fn decode(&mut self, packet: &[u8], selected: &[u16]) -> Hr<(u32, Vec<Frame>)> {
        let result = self.decode_inner(packet, selected);
        if result.is_err() {
            self.clear();
        }
        result
    }

    fn decode_inner(&mut self, packet: &[u8], selected: &[u16]) -> Hr<(u32, Vec<Frame>)> {
        let mut ready = Vec::new();
        let send_ms = visit(packet, |stamp, offset, expected, data| {
            if selected.contains(&stamp.stream) {
                self.append(stamp, offset, expected, data, &mut ready)?;
            }
            Ok(())
        })?;
        Ok((send_ms, ready))
    }
}

/// Inspect payloads without allocating their media objects. The splitter,
/// file reader and indexer must agree on replicated data and packet padding.
pub(super) fn visit(
    packet: &[u8],
    mut payload: impl FnMut(Stamp, usize, Option<usize>, &[u8]) -> Hr<()>,
) -> Hr<u32> {
    let mut input = Input { bytes: packet };
    let mut flags = input.byte()?;
    if flags & 0x80 != 0 {
        if flags & 0x10 != 0 {
            return Err(MF_E_ASF_OPAQUEPACKET);
        }
        if flags & 0x60 != 0 {
            return Err(INVALID);
        }
        input.take((flags & 15) as usize)?;
        flags = input.byte()?;
    }
    let props = input.byte()?;
    if props >> 6 != 1 {
        return Err(INVALID);
    }
    let coded_size = input.field(flags >> 5)? as usize;
    let size = if coded_size == 0 {
        packet.len()
    } else {
        coded_size
    };
    let _sequence = input.field(flags >> 1)?;
    let padding = input.field(flags >> 3)? as usize;
    let send_ms = input.field(3)?;
    let duration = input.field(2)? as u16;
    let start = packet.len() - input.bytes.len();
    let end = size.checked_sub(padding).ok_or(INVALID)?;
    if size > packet.len() {
        return Err(INVALID);
    }
    input.bytes = packet.get(start..end).ok_or(INVALID)?;
    let (count, lengths) = if flags & 1 != 0 {
        let f = input.byte()?;
        if f & 0x3f == 0 || f >> 6 == 0 {
            return Err(INVALID);
        }
        (f & 0x3f, f >> 6)
    } else {
        (1, 0)
    };

    for _ in 0..count {
        let stream_byte = input.byte()?;
        let stream = u16::from(stream_byte & 0x7f);
        if stream == 0 {
            return Err(INVALID);
        }
        let object = input.field(props >> 4)?;
        let offset = input.field(props >> 2)?;
        let replicated_len = input.field(props)? as usize;
        let mut replica = Input {
            bytes: input.take(replicated_len)?,
        };
        let len = if lengths == 0 {
            input.bytes.len()
        } else {
            input.field(lengths)? as usize
        };
        let data = input.take(len)?;
        let mut stamp = Stamp {
            stream,
            object,
            clean: stream_byte & 0x80 != 0,
            pts_ms: send_ms,
            duration_ms: if count == 1 { duration } else { 0 },
        };
        if replicated_len == 1 {
            // Compressed payloads use the offset field as the first
            // presentation timestamp, followed by a one-byte delta.
            let mut sub = Input { bytes: data };
            stamp.pts_ms = offset;
            stamp.duration_ms = u16::from(replica.byte()?);
            if sub.bytes.is_empty() {
                return Err(INVALID);
            }
            while !sub.bytes.is_empty() {
                let n = sub.byte()? as usize;
                if n == 0 {
                    return Err(INVALID);
                }
                let bytes = sub.take(n)?;
                payload(stamp, 0, Some(n), bytes)?;
                stamp.object = stamp.object.wrapping_add(1);
                stamp.pts_ms = stamp.pts_ms.wrapping_add(u32::from(stamp.duration_ms));
            }
        } else {
            let expected = if replicated_len == 0 {
                None
            } else {
                let size = replica.field(3)? as usize;
                stamp.pts_ms = replica.field(3)?;
                Some(size)
            };
            payload(stamp, offset as usize, expected, data)?;
        }
    }
    if !input.bytes.is_empty() {
        return Err(INVALID);
    }
    Ok(send_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: Stamp = Stamp {
        stream: 23,
        clean: true,
        object: 39,
        pts_ms: 177,
        duration_ms: 10,
    };

    #[test]
    fn fixed_packets_encode_padding_replicated_data_and_continuation_offsets() {
        let data: Vec<u8> = (0..87).collect();
        let packets = encode(SAMPLE, 74, &data, 64).unwrap();
        assert_eq!(packets.len(), 3);
        assert_eq!(
            &packets[0][..28],
            &[
                0x82, 0, 0, 0x10, 0x5d, 0, 0, 74, 0, 0, 0, 10, 0, 0x97, 39, 0, 0, 0, 0, 8, 87, 0,
                0, 0, 177, 0, 0, 0
            ]
        );
        assert_eq!(packets[1][15], 36);
        assert_eq!(packets[2][15], 72);
        assert_eq!(packets[2][5], 21);
        let mut decoder = Decoder::default();
        assert!(decoder.decode(&packets[0], &[23]).unwrap().1.is_empty());
        assert!(decoder.decode(&packets[1], &[23]).unwrap().1.is_empty());
        let (send, frames) = decoder.decode(&packets[2], &[23]).unwrap();
        assert_eq!(send, 74);
        assert_eq!(
            frames,
            vec![Frame {
                stamp: SAMPLE,
                bytes: data,
            }]
        );
        assert!(decoder.decode(&packets[2], &[23]).is_err());
        assert!(decoder.decode(&packets[0], &[7]).unwrap().1.is_empty());
        let wide = encode(SAMPLE, 0, &[7, 8], 70_000).unwrap();
        assert_eq!(wide[0][3], 0x18);
        assert_eq!(decoder.decode(&wide[0], &[23]).unwrap().1[0].bytes, [7, 8]);
    }

    #[test]
    fn explicit_packet_lengths_multiple_streams_and_compressed_subpayloads() {
        let mut multiple = vec![
            0x43, 0x5d, 0, 0, 31, 20, 0, 0, 0, 6, 0, 0x82, 0x81, 1, 0, 0, 0, 0, 8, 3, 0, 0, 0, 21,
            0, 0, 0, 3, 0, 2, 3, 4, 0x02, 2, 0, 0, 0, 0, 8, 4, 0, 0, 0, 23, 0, 0, 0, 4, 0, 5, 6, 7,
            8,
        ];
        multiple[2] = multiple.len() as u8;
        let mut decoder = Decoder::default();
        let (send, frames) = decoder.decode(&multiple, &[1, 2]).unwrap();
        assert_eq!(send, 20);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].bytes, [2, 3, 4]);
        assert!(frames[0].stamp.clean);
        assert_eq!(frames[1].bytes, [5, 6, 7, 8]);
        assert!(!frames[1].stamp.clean);
        assert_eq!(frames[1].stamp.pts_ms, 23);
        assert_eq!(decoder.decode(&multiple, &[2]).unwrap().1, frames[1..]);
        assert!(decoder.decode(&multiple, &[]).unwrap().1.is_empty());
        let compressed = [
            0, 0x5d, 7, 0, 0, 0, 6, 0, 0x81, 3, 23, 0, 0, 0, 1, 4, 2, 1, 2, 3, 3, 4, 5,
        ];
        let (_, frames) = decoder.decode(&compressed, &[1]).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].stamp.pts_ms, 23);
        assert_eq!(frames[1].stamp.pts_ms, 27);
        assert_eq!(frames[1].bytes, [3, 4, 5]);
        for n in 0..multiple.len() {
            assert_eq!(decoder.decode(&multiple[..n], &[1, 2]), Err(INVALID));
        }
    }

    #[test]
    fn malformed_packets_cannot_splice_noncontiguous_media_objects() {
        let mut decoder = Decoder::default();
        let mut parts = encode(SAMPLE, 0, &[42; 64], 64).unwrap();
        assert_eq!(
            decoder.decode(&[0x92, 0, 0], &[23]),
            Err(MF_E_ASF_OPAQUEPACKET)
        );
        assert!(decoder.decode(&parts[0], &[23]).unwrap().1.is_empty());
        parts[1][15] = 34;
        assert_eq!(decoder.decode(&parts[1], &[23]), Err(INVALID));
        parts[1][15] = 36;
        assert_eq!(decoder.decode(&parts[1], &[23]), Err(INVALID));
        let mut first = parts[0].clone();
        first[5] = 0xff;
        assert_eq!(decoder.decode(&first, &[23]), Err(INVALID));
        first[5] = 0;
        first[19] = 7;
        assert_eq!(decoder.decode(&first, &[23]), Err(INVALID));
        first[19] = 8;
        first[20..24].fill(0xff);
        assert!(decoder.decode(&first, &[23]).unwrap().1.is_empty());
        decoder.clear();
        assert_eq!(encode(SAMPLE, 0, &[42], 28), Err(INVALID));
        assert_eq!(encode(SAMPLE, 0, &[], DEFAULT_SIZE), Err(INVALID));
        assert_eq!(
            encode(
                Stamp {
                    stream: 128,
                    ..SAMPLE
                },
                0,
                &[7],
                DEFAULT_SIZE
            ),
            Err(MF_E_INVALIDSTREAMNUMBER)
        );
    }
}
