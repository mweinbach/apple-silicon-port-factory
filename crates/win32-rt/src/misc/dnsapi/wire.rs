//! DNS label traversal shared by DNSAPI and MSWSOCK. RFC 1035 §§2.3.4,
//! 4.1.4 bound the full uncompressed name and direct pointers to a prior
//! occurrence. The caller chooses how label octets appear in its output.

/// Return the first byte following the name in its original record, even
/// when a suffix comes from an earlier record in the packet.
pub(in crate::misc) fn labels(
    packet: &[u8],
    start: usize,
    mut accept: impl FnMut(&[u8]),
) -> Option<usize> {
    let mut segment = start;
    let mut pos = start;
    let mut limit = packet.len();
    let mut consumed = None;
    let mut expanded = 1; // Root label.
    loop {
        let size = *packet.get(..limit)?.get(pos)?;
        pos += 1;
        match size {
            0 => return Some(consumed.unwrap_or(pos)),
            1..=63 => {
                expanded += 1 + size as usize;
                if expanded > 255 {
                    return None;
                }
                let end = pos + size as usize;
                accept(packet.get(..limit)?.get(pos..end)?);
                pos = end;
            }
            0xc0..=0xff => {
                let low = *packet.get(..limit)?.get(pos)?;
                let target = (usize::from(size & 0x3f) << 8) | usize::from(low);
                if target >= segment {
                    return None;
                }
                consumed.get_or_insert(pos + 1);
                // Each indirection shrinks the readable prefix. A cycle
                // or overlap cannot consume bytes in a later segment.
                limit = segment;
                segment = target;
                pos = target;
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prior_suffixes_are_chained_without_advancing_the_record_cursor() {
        let packet = b"\x03net\0\x03one\xc0\0\x03two\xc0\x05\xaa";
        let mut parts = Vec::new();
        assert_eq!(labels(packet, 11, |p| parts.push(p.to_vec())), Some(17));
        assert_eq!(parts, [b"two".to_vec(), b"one".to_vec(), b"net".to_vec()]);
        for (bad, start) in [
            (&[0xc0, 0][..], 0),       // self
            (&[0xc0, 2, 0][..], 0),    // forward
            (&[1, 1, 0xc0, 0][..], 2), // overlaps own suffix
            (&[0, 0xc0][..], 1),       // truncated pointer
            (&[0x40, 0][..], 0),       // reserved tag
            (&[0x80, 0][..], 0),
            (&[3, 1, 2][..], 0),
        ] {
            assert_eq!(labels(bad, start, |_| {}), None);
        }
    }

    #[test]
    fn decompressed_size_includes_each_length_and_the_root() {
        let mut packet = Vec::new();
        for count in [63u8, 63, 63, 61] {
            packet.push(count);
            packet.extend(std::iter::repeat_n(b'a', count as usize));
        }
        packet.push(0);
        assert_eq!(labels(&packet, 0, |_| {}), Some(255));
        packet.extend([1, b'x', 0xc0, 0]);
        assert_eq!(labels(&packet, 255, |_| {}), None);
        packet[192] = 62;
        packet.insert(254, b'a');
        assert_eq!(labels(&packet, 0, |_| {}), None);
    }
}
