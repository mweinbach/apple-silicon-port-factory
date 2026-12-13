//! LZNT1 framing, fragment behavior and decoder adapted from Wine 12.0-rc2
//! dlls/ntdll/{rtl.c,tests/rtl.c}. The encoder uses a bounded hash chain to
//! emit actual phrase tokens, with raw blocks for incompressible input.
//! Copyright 1996-1998 Marcus Meissner, 1999 Alex Korobka, 2003 Thomas Mertes,
//! 2025 Zhiyi Zhang for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::types::NTSTATUS;
use std::ptr;

const BAD_BUFFER: NTSTATUS = 0xc000_0242u32 as i32;
const UNSUPPORTED: NTSTATUS = 0xc000_025fu32 as i32;
const ACCESS_VIOLATION: NTSTATUS = 0xc000_0005u32 as i32;
const BLOCK: usize = 4096;
const HASH_SLOTS: usize = 4096;
const EMPTY: u16 = u16::MAX;

fn check_format(format: u16) -> Result<(), NTSTATUS> {
    match format & 0xff {
        0 | 1 => Err(STATUS_INVALID_PARAMETER),
        2 => Ok(()),
        _ => Err(UNSUPPORTED),
    }
}

pub unsafe extern "win64" fn RtlGetCompressionWorkSpaceSize(
    format: u16,
    compress: *mut u32,
    decompress: *mut u32,
) -> NTSTATUS {
    if let Err(status) = check_format(format) {
        return status;
    }
    if !compress.is_null() {
        compress.write_unaligned((HASH_SLOTS * 2) as u32);
    }
    if !decompress.is_null() {
        decompress.write_unaligned(BLOCK as u32);
    }
    STATUS_SUCCESS
}

// The 16-bit phrase token uses more bits for its distance as more history
// becomes available. At position 16, distance-1 still fits in four bits.
fn length_bits(position: usize) -> usize {
    let bits = usize::BITS - position.saturating_sub(1).leading_zeros();
    16 - bits.clamp(4, 12) as usize
}

fn hash(input: &[u8], pos: usize) -> usize {
    let word = usize::from(input[pos]) << 16
        | usize::from(input[pos + 1]) << 8
        | usize::from(input[pos + 2]);
    (word.wrapping_mul(0x9e37_79b1) >> 20) & (HASH_SLOTS - 1)
}

// Each occurrence is inserted at most once. The scratch table is guest
// memory, possibly unaligned. All positions and links are block-relative.
unsafe fn encode_chunk(
    input: &[u8],
    heads: *mut u16,
    links: &mut [u16],
    probes: usize,
    encoded: &mut Vec<u8>,
) {
    heads.cast::<u8>().write_bytes(0xff, HASH_SLOTS * 2);
    encoded.clear();
    let mut pos = 0;
    while pos < input.len() && encoded.len() < input.len() {
        let flags = encoded.len();
        encoded.push(0);
        for bit in 0..8 {
            if pos == input.len() {
                break;
            }
            let nbits = length_bits(pos);
            let limit = (input.len() - pos).min((1 << nbits) + 2);
            let mut best = 0;
            let mut distance = 0;
            if limit >= 3 {
                let mut candidate = heads.add(hash(input, pos)).read_unaligned();
                for _ in 0..probes {
                    if candidate == EMPTY {
                        break;
                    }
                    let previous = candidate as usize;
                    let mut n = 0;
                    // Runs may copy from newly produced bytes in the same phrase.
                    while n < limit && input[previous + n] == input[pos + n] {
                        n += 1;
                    }
                    if n >= 3 && n > best {
                        best = n;
                        distance = pos - previous;
                        if n == limit {
                            break;
                        }
                    }
                    candidate = links[previous];
                }
            }
            if best >= 3 {
                let token = ((distance - 1) << nbits) | (best - 3);
                encoded[flags] |= 1 << bit;
                encoded.extend_from_slice(&(token as u16).to_le_bytes());
            } else {
                encoded.push(input[pos]);
                best = 1;
            }
            for i in pos..pos + best {
                if i + 3 > input.len() {
                    break;
                }
                let head = heads.add(hash(input, i));
                links[i] = head.read_unaligned();
                head.write_unaligned(i as u16);
            }
            pos += best;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RtlCompressBuffer(
    format: u16,
    src: *const u8,
    len: u32,
    dst: *mut u8,
    capacity: u32,
    _chunk_size: u32,
    final_size: *mut u32,
    workspace: *mut u8,
) -> NTSTATUS {
    if let Err(status) = check_format(format) {
        return status;
    }
    if (len != 0 && src.is_null()) || (capacity != 0 && dst.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    let input = if len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(src, len as usize)
    };
    let mut fallback;
    let heads = if workspace.is_null() {
        fallback = vec![EMPTY; HASH_SLOTS];
        fallback.as_mut_ptr()
    } else {
        workspace.cast::<u16>()
    };
    let probes = if format & 0x100 != 0 { 128 } else { 8 };
    let mut links = vec![EMPTY; BLOCK];
    let mut encoded = Vec::with_capacity(BLOCK + 16);
    let mut written = 0usize;
    // Wine uses 4 KiB LZNT1 chunks regardless of the suggested chunk size.
    for chunk in input.chunks(BLOCK) {
        encode_chunk(chunk, heads, &mut links, probes, &mut encoded);
        let (flags, data) = if encoded.len() < chunk.len() {
            (0xb000u16, encoded.as_slice())
        } else {
            (0x3000u16, chunk)
        };
        let next = written + 2 + data.len();
        if next > capacity as usize {
            return STATUS_BUFFER_TOO_SMALL;
        }
        let header = flags | (data.len() as u16 - 1);
        dst.add(written)
            .cast::<u16>()
            .write_unaligned(header.to_le());
        ptr::copy_nonoverlapping(data.as_ptr(), dst.add(written + 2), data.len());
        written = next;
    }
    if !final_size.is_null() {
        final_size.write_unaligned(written as u32);
    }
    STATUS_SUCCESS
}

fn decode_chunk(input: &[u8], output: &mut [u8]) -> Result<usize, NTSTATUS> {
    let mut cursor = 0;
    let mut used = 0;
    while cursor < input.len() && used < output.len() {
        let flags = input[cursor];
        cursor += 1;
        for bit in 0..8 {
            if cursor == input.len() || used == output.len() {
                break;
            }
            if flags & (1 << bit) == 0 {
                output[used] = input[cursor];
                used += 1;
                cursor += 1;
                continue;
            }
            let pair = input.get(cursor..cursor + 2).ok_or(BAD_BUFFER)?;
            let token = u16::from_le_bytes([pair[0], pair[1]]) as usize;
            cursor += 2;
            let nbits = length_bits(used);
            let distance = (token >> nbits) + 1;
            let length = (token & ((1 << nbits) - 1)) + 3;
            if distance > used {
                return Err(BAD_BUFFER);
            }
            for _ in 0..length.min(output.len() - used) {
                output[used] = output[used - distance];
                used += 1;
            }
        }
    }
    Ok(used)
}

unsafe fn decode(
    mut input: &[u8],
    dst: *mut u8,
    capacity: usize,
    offset: usize,
    workspace: *mut u8,
) -> Result<usize, NTSTATUS> {
    if input.len() < 2 {
        return Err(BAD_BUFFER);
    }
    let mut skip_chunks = offset / BLOCK;
    let skip = offset % BLOCK;
    let mut first = true;
    let mut written = 0;
    let mut buffer = [0u8; BLOCK];
    while input.len() >= 2 {
        let header = u16::from_le_bytes([input[0], input[1]]);
        if header == 0 {
            break;
        }
        let bytes = (header as usize & 0xfff) + 1;
        let body = input.get(2..2 + bytes).ok_or(BAD_BUFFER)?;
        input = &input[2 + bytes..];
        if skip_chunks != 0 {
            skip_chunks -= 1;
            continue;
        }
        if !first {
            // A following chunk starts at the next 4 KiB boundary. A last
            // short chunk has no padding, even if output capacity remains.
            let pad = (BLOCK - (written + skip) % BLOCK) % BLOCK;
            if pad >= capacity - written {
                break;
            }
            if pad != 0 {
                dst.add(written).write_bytes(0, pad);
                written += pad;
            }
        }
        if written == capacity {
            break;
        }
        let trim = if first { skip } else { 0 };
        let data = if header & 0x8000 != 0 {
            if trim != 0 && workspace.is_null() {
                return Err(ACCESS_VIOLATION);
            }
            let limit = if trim != 0 {
                BLOCK
            } else {
                (capacity - written).min(BLOCK)
            };
            let used = decode_chunk(body, &mut buffer[..limit])?;
            if trim != 0 {
                ptr::copy_nonoverlapping(buffer.as_ptr(), workspace, used);
            }
            &buffer[..used]
        } else {
            body
        };
        if let Some(tail) = data.get(trim..) {
            let n = tail.len().min(capacity - written);
            ptr::copy_nonoverlapping(tail.as_ptr(), dst.add(written), n);
            written += n;
        }
        first = false;
    }
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RtlDecompressFragment(
    format: u16,
    dst: *mut u8,
    capacity: u32,
    src: *const u8,
    len: u32,
    offset: u32,
    final_size: *mut u32,
    workspace: *mut u8,
) -> NTSTATUS {
    if let Err(status) = check_format(format) {
        return status;
    }
    if len < 2 {
        return BAD_BUFFER;
    }
    if src.is_null() || (capacity != 0 && dst.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    let input = std::slice::from_raw_parts(src, len as usize);
    match decode(input, dst, capacity as usize, offset as usize, workspace) {
        Ok(size) => {
            if !final_size.is_null() {
                final_size.write_unaligned(size as u32);
            }
            STATUS_SUCCESS
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn RtlDecompressBuffer(
    format: u16,
    dst: *mut u8,
    capacity: u32,
    src: *const u8,
    len: u32,
    final_size: *mut u32,
) -> NTSTATUS {
    RtlDecompressFragment(
        format,
        dst,
        capacity,
        src,
        len,
        0,
        final_size,
        ptr::null_mut(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn lznt1_reference_vectors_and_malformed_tokens() {
        unsafe {
            let input = b"\x06\xb0\x10Wine\x05\x30";
            let mut copy = [0xcdu8; 14];
            let out = copy.as_mut_ptr().add(1);
            let mut size = 0;
            for cap in 0..=12 {
                copy.fill(0xcd);
                assert_eq!(
                    RtlDecompressBuffer(2, out, cap, input.as_ptr(), 9, &mut size),
                    STATUS_SUCCESS
                );
                assert_eq!(size, cap);
                assert_eq!(&copy[1..1 + cap as usize], &b"WineWineWine"[..cap as usize]);
                assert!(copy[1 + cap as usize..].iter().all(|&v| v == 0xcd));
            }
            for bad in [
                &b""[..],
                b"\x01",
                b"\x00\x30",
                b"\x06\xb0\x10Wine\x05\x40",
                b"\x05\xb0\x10Wine\x05",
                b"\x07\x30Wine",
                b"\x00\xb0\x02\x00\xb0",
            ] {
                size = 0xdead_beef;
                assert_eq!(
                    RtlDecompressBuffer(2, out, 12, bad.as_ptr(), bad.len() as u32, &mut size),
                    BAD_BUFFER
                );
                assert_eq!(size, 0xdead_beef);
            }
            assert_eq!(
                RtlDecompressBuffer(2, out, 12, b"\x00\x00".as_ptr(), 2, &mut size),
                STATUS_SUCCESS
            );
            assert_eq!(size, 0);
            assert_eq!(copy[0], 0xcd);
        }
    }

    #[test]
    fn fragment_skips_whole_blocks_and_pads_only_before_the_next_chunk() {
        unsafe {
            let input = b"\x06\xb0\x10Wine\x05\x30\x03\x30tail";
            let mut workspace = [0xcdu8; BLOCK];
            let mut buf = [0xcdu8; BLOCK + 8];
            let mut size = 0xdead_beef;
            assert_eq!(
                RtlDecompressFragment(
                    2,
                    buf.as_mut_ptr(),
                    10,
                    input.as_ptr(),
                    15,
                    9,
                    &mut size,
                    null_mut()
                ),
                ACCESS_VIOLATION
            );
            assert_eq!(size, 0xdead_beef);
            assert_eq!(
                RtlDecompressFragment(
                    2,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    input.as_ptr(),
                    15,
                    9,
                    &mut size,
                    workspace.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(size, 4091);
            assert_eq!(&buf[..3], b"ine");
            assert!(buf[3..4087].iter().all(|&v| v == 0));
            assert_eq!(&buf[4087..4091], b"tail");
            assert_eq!(buf[4091], 0xcd);
            assert_eq!(
                RtlDecompressFragment(
                    2,
                    buf.as_mut_ptr(),
                    8,
                    input.as_ptr(),
                    15,
                    4097,
                    &mut size,
                    null_mut()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(size, 3);
            assert_eq!(&buf[..3], b"ail");
        }
    }

    #[test]
    fn encoder_emits_phrases_and_exact_fragment_sizes_at_bit_transitions() {
        unsafe {
            let mut compress = 0;
            let mut decompress = 0;
            assert_eq!(
                RtlGetCompressionWorkSpaceSize(0, &mut compress, &mut decompress),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlGetCompressionWorkSpaceSize(1, null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlGetCompressionWorkSpaceSize(0xff, null_mut(), null_mut()),
                UNSUPPORTED
            );
            assert_eq!(
                RtlGetCompressionWorkSpaceSize(0x102, &mut compress, &mut decompress),
                STATUS_SUCCESS
            );
            assert_eq!(decompress, 4096);
            let mut workspace = vec![0xcdu8; compress as usize + 2];
            let work = workspace.as_mut_ptr().add(1);
            let input = b"WineWineWine\0";
            let mut encoded = [0xcdu8; 32];
            let mut size = 0xdead_beef;
            assert_eq!(
                RtlCompressBuffer(
                    2,
                    input.as_ptr(),
                    13,
                    encoded.as_mut_ptr(),
                    4,
                    4096,
                    &mut size,
                    work
                ),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(size, 0xdead_beef);
            assert_eq!(
                RtlCompressBuffer(
                    2,
                    input.as_ptr(),
                    13,
                    encoded.as_mut_ptr(),
                    32,
                    4096,
                    &mut size,
                    work
                ),
                STATUS_SUCCESS
            );
            assert_eq!(size, 10);
            assert_eq!(&encoded[..10], b"\x07\xb0\x10Wine\x05\x30\0");
            assert_eq!(encoded[10], 0xcd);
            assert_eq!(workspace[0], 0xcd);
            assert_eq!(*workspace.last().unwrap(), 0xcd);
            assert_eq!(
                RtlCompressBuffer(2, null(), 0, null_mut(), 0, 4096, &mut size, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(size, 0);
            for bits in 4..12 {
                assert_eq!(length_bits(1 << bits), 16 - bits);
                assert_eq!(length_bits((1 << bits) + 1), 15 - bits);
            }
        }
    }

    #[test]
    fn lznt1_roundtrips_raw_and_compressed_blocks_across_fragment_boundaries() {
        unsafe {
            let mut x = 7u32;
            let mut input = Vec::new();
            for _ in 0..BLOCK {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                input.push(x as u8);
            }
            input.extend_from_slice(&[0xdbu8; BLOCK]);
            input.extend((0..3977).map(|i| (i % 71) as u8));
            let mut encoded = vec![0xcdu8; input.len() + 10];
            let mut work = [0xcdu8; BLOCK];
            for format in [2, 0x102] {
                let mut size = 0;
                assert_eq!(
                    RtlCompressBuffer(
                        format,
                        input.as_ptr(),
                        input.len() as u32,
                        encoded.as_mut_ptr(),
                        encoded.len() as u32,
                        4096,
                        &mut size,
                        null_mut()
                    ),
                    STATUS_SUCCESS
                );
                assert!(size < 8192);
                assert_eq!(u16::from_le_bytes([encoded[0], encoded[1]]), 0x3fff);
                assert_ne!(encoded[BLOCK + 3] & 0x80, 0);
                for offset in [
                    0usize,
                    1,
                    17,
                    4095,
                    4096,
                    4100,
                    8191,
                    8192,
                    input.len(),
                    input.len() + 1,
                ] {
                    let mut decoded = vec![0xcdu8; input.len() + 1];
                    let mut n = 0;
                    assert_eq!(
                        RtlDecompressFragment(
                            format,
                            decoded.as_mut_ptr(),
                            decoded.len() as u32,
                            encoded.as_ptr(),
                            size,
                            offset as u32,
                            &mut n,
                            work.as_mut_ptr()
                        ),
                        STATUS_SUCCESS
                    );
                    assert_eq!(n as usize, input.len().saturating_sub(offset));
                    assert_eq!(
                        &decoded[..n as usize],
                        input.get(offset..).unwrap_or_default()
                    );
                    assert_eq!(decoded[n as usize], 0xcd);
                }
            }
        }
    }
}
