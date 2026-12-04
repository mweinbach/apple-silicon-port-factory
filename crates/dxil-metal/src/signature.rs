//! Checked signature tables for both DXIL and SM4/5 token containers.
//!
//! Preserve the original fields for guest reflection and linkage. Stage-specific
//! rules (system values, register packing, type compatibility) belong to callers.

use crate::{dxbc::Container, Error};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureKind {
    Input,
    Output,
    PatchConstant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignatureParameter<'a> {
    pub semantic_name: &'a str,
    pub semantic_index: u32,
    pub system_value_type: u32,
    pub component_type: u32,
    pub register: u32,
    pub mask: u8,
    /// Raw ReadWriteMask, including high bits. Input bits indicate reads.
    /// Output bits indicate lanes never written.
    pub read_write_mask: u8,
    pub stream: u32,
    pub min_precision: u32,
}

impl SignatureParameter<'_> {
    pub fn matches(&self, name: &str, index: u32) -> bool {
        self.semantic_index == index && self.semantic_name.eq_ignore_ascii_case(name)
    }
}

fn layout(fourcc: [u8; 4]) -> Option<(SignatureKind, usize)> {
    use SignatureKind::*;
    Some(match &fourcc {
        b"ISGN" => (Input, 24),
        b"OSGN" => (Output, 24),
        b"PCSG" => (PatchConstant, 24),
        b"OSG5" => (Output, 28),
        b"ISG1" => (Input, 32),
        b"OSG1" => (Output, 32),
        b"PSG1" => (PatchConstant, 32),
        _ => return None,
    })
}

/// Read exactly one table. An explicitly empty signature succeeds. A missing
/// table, multiple versions of the same table or a malformed record is an error.
pub fn read_signature<'a>(
    container: &Container<'a>,
    kind: SignatureKind,
) -> Result<Vec<SignatureParameter<'a>>, Error> {
    let mut parts = container
        .parts
        .iter()
        .filter(|p| layout(p.fourcc).is_some_and(|(k, _)| k == kind));
    let part = parts
        .next()
        .ok_or_else(|| Error::InvalidInput(format!("missing {kind:?} signature")))?;
    if parts.next().is_some() {
        return Err(Error::InvalidInput(format!("multiple {kind:?} signatures")));
    }
    parse_signature_chunk(part.fourcc, part.data)
}

/// Parse one chunk payload, excluding its FourCC and byte length. Legacy tables
/// omit the stream and/or minimum precision, which default to zero.
pub fn parse_signature_chunk(
    fourcc: [u8; 4],
    data: &[u8],
) -> Result<Vec<SignatureParameter<'_>>, Error> {
    let (_, stride) = layout(fourcc)
        .ok_or_else(|| Error::InvalidInput(format!("unknown signature FourCC {fourcc:?}")))?;
    let bad = |reason: &str| {
        Error::InvalidInput(format!(
            "{} signature: {reason}",
            String::from_utf8_lossy(&fourcc)
        ))
    };
    // All word offsets below are constants within the checked header or record.
    let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    if data.len() < 8 {
        return Err(bad("truncated header"));
    }
    let count = word(data, 0) as usize;
    let start = word(data, 4) as usize;
    let end = count
        .checked_mul(stride)
        .and_then(|n| start.checked_add(n))
        .ok_or_else(|| bad("record table overflow"))?;
    // Bound allocations even for oversized chunks. Four streams of 32 four-lane
    // registers fit comfortably here, including extra system values.
    if count > 4096 || start < 8 || end > data.len() {
        return Err(bad("invalid record table"));
    }
    data[start..end]
        .chunks_exact(stride)
        .enumerate()
        .map(|(i, record)| {
            let row = if stride == 24 { record } else { &record[4..] };
            let offset = word(row, 0) as usize;
            let semantic_name = data
                .get(offset..)
                .filter(|_| offset >= end)
                .and_then(|b| b.iter().position(|&v| v == 0).map(|n| &b[..n]))
                .filter(|b| !b.is_empty())
                .and_then(|b| std::str::from_utf8(b).ok())
                .ok_or_else(|| bad(&format!("invalid semantic name at record {i}")))?;
            Ok(SignatureParameter {
                semantic_name,
                semantic_index: word(row, 4),
                system_value_type: word(row, 8),
                component_type: word(row, 12),
                register: word(row, 16),
                mask: row[20],
                read_write_mask: row[21],
                stream: if stride > 24 { word(record, 0) } else { 0 },
                min_precision: if stride == 32 { word(record, 28) } else { 0 },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxbc::build_container;

    fn chunk(stride: usize) -> Vec<u8> {
        // Include padding between header and records to exercise the actual table offset.
        let mut fields = vec![1u32, 12, 0];
        if stride > 24 {
            fields.push(2);
        }
        fields.extend([12 + stride as u32, 3, 65, 3, u32::MAX, 0xfe01]);
        if stride == 32 {
            fields.push(1);
        }
        let mut data: Vec<_> = fields.into_iter().flat_map(u32::to_le_bytes).collect();
        data.extend_from_slice(b"Test\0");
        data
    }

    #[test]
    fn reads_every_layout_without_normalizing_guest_fields() {
        for (tag, stride) in [
            (*b"ISGN", 24),
            (*b"OSGN", 24),
            (*b"PCSG", 24),
            (*b"OSG5", 28),
            (*b"ISG1", 32),
            (*b"OSG1", 32),
            (*b"PSG1", 32),
        ] {
            let data = chunk(stride);
            let rows = parse_signature_chunk(tag, &data).unwrap();
            assert_eq!(
                rows,
                [SignatureParameter {
                    semantic_name: "Test",
                    semantic_index: 3,
                    system_value_type: 65,
                    component_type: 3,
                    register: u32::MAX,
                    mask: 1,
                    read_write_mask: 0xfe,
                    stream: if stride > 24 { 2 } else { 0 },
                    min_precision: u32::from(stride == 32),
                }]
            );
            assert!(rows[0].matches("tEST", 3));
            assert!(!rows[0].matches("Test", 0));
        }
    }

    #[test]
    fn rejects_truncation_bad_offsets_counts_and_names() {
        let data = chunk(32);
        let parse = |b: &[u8]| parse_signature_chunk(*b"ISG1", b).is_err();
        for end in 0..data.len() {
            assert!(parse(&data[..end]), "accepted prefix {end}");
        }
        for (offset, value) in [
            (0, u32::MAX),
            (4, 4),
            (4, u32::MAX),
            (16, 12),
            (16, u32::MAX),
            (16, 48),
        ] {
            let mut broken = data.clone();
            broken[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(parse(&broken));
        }
        let mut broken = data.clone();
        broken[44] = 0xff;
        assert!(parse(&broken));
        assert!(parse_signature_chunk(*b"DXIL", &data).is_err());
    }

    #[test]
    fn distinguishes_missing_empty_and_ambiguous_signatures() {
        let empty = [0, 0, 0, 0, 8, 0, 0, 0];
        let bytes = build_container(&[(*b"ISGN", &empty), (*b"OSG1", &empty), (*b"OSGN", &empty)]);
        let c = Container::parse(&bytes).unwrap();
        assert!(read_signature(&c, SignatureKind::Input).unwrap().is_empty());
        assert!(read_signature(&c, SignatureKind::Output).is_err());
        assert!(read_signature(&c, SignatureKind::PatchConstant).is_err());
    }

    #[test]
    fn reads_original_dxil_and_borrows_names_from_the_bytes() {
        let bytes = include_bytes!("../tests/fixtures/entry_v2.vs.dxil");
        let c = Container::parse(bytes).unwrap();
        let input = read_signature(&c, SignatureKind::Input).unwrap();
        let output = read_signature(&c, SignatureKind::Output).unwrap();
        assert!(input[0].matches("SV_VertexID", 0));
        assert!(output[0].matches("SV_Position", 0));
        assert_eq!(output[0].read_write_mask, 0xf0);
        assert!(bytes
            .as_ptr_range()
            .contains(&output[0].semantic_name.as_ptr()));
    }
}
