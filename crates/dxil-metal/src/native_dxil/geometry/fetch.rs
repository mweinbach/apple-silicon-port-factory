use super::super::{invalid, unsupported, Result};
use crate::{
    dxbc::{Container, ProgramKind},
    signature::{read_signature, SignatureKind, SignatureParameter},
    InputElement,
};
use std::collections::BTreeSet;

/// Append these layout bytes to 31 little-endian RuntimeVertexBuffer records
/// at buffer 6. Each row describes one VS input register. The VS takes system
/// IDs separately, before adding draw base offsets for the memory fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VertexFetch {
    /// Bit per consumed D3D input slot.
    pub slots: u32,
    bytes: [u8; 32 * 16],
}

/// Defines PFVertexInputs and pf_fetch(inputs, register, vertexIndex,
/// instanceID, firstInstance). vertexIndex includes the draw's base vertex.
/// instanceID is zero-based. Returns register bits with D3D missing defaults.
pub const VERTEX_FETCH_MSL: &str = include_str!("fetch.metal");

// Encoded in the low byte of the layout's format word. Decode after bounds
// checking the whole element, including lanes that the VS never reads.
#[derive(Clone, Copy)]
#[repr(u32)]
enum Format {
    Uint = 1,
    Sint = 2,
    Float = 3,
    Unorm = 4,
    Snorm = 5,
}

fn format(dxgi: u32) -> Result<(Format, u32, u32)> {
    use Format::*;
    let kind = match dxgi {
        2 | 6 | 10 | 16 | 34 | 41 | 54 => Float,
        3 | 7 | 12 | 17 | 30 | 36 | 42 | 50 | 57 | 62 => Uint,
        4 | 8 | 14 | 18 | 32 | 38 | 43 | 52 | 59 | 64 => Sint,
        11 | 28 | 35 | 49 | 56 | 61 => Unorm,
        13 | 31 | 37 | 51 | 58 | 63 => Snorm,
        _ => return Err(unsupported(format!("vertex DXGI format {dxgi}"))),
    };
    let (lanes, bytes) = match dxgi {
        2..=4 => (4, 4),
        6..=8 => (3, 4),
        16..=18 => (2, 4),
        41..=43 => (1, 4),
        10..=14 => (4, 2),
        34..=38 => (2, 2),
        54..=59 => (1, 2),
        28..=32 => (4, 1),
        49..=52 => (2, 1),
        _ => (1, 1),
    };
    Ok((kind, lanes, bytes))
}

impl VertexFetch {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Resolve APPEND_ALIGNED_ELEMENT in declaration order, including unused
    /// layout elements. Reject ambiguous matches, unknown conversions and
    /// absent inputs before issuing a draw.
    pub fn new(vs: &[u8], layout: &[InputElement]) -> Result<Self> {
        let container = Container::parse(vs).map_err(|e| invalid(e.to_string()))?;
        if container
            .program()
            .is_none_or(|p| p.kind != ProgramKind::Vertex)
        {
            return Err(invalid("vertex fetch requires a vertex shader"));
        }
        let inputs =
            read_signature(&container, SignatureKind::Input).map_err(|e| invalid(e.to_string()))?;
        Self::resolve(&inputs, layout)
    }

    fn resolve(inputs: &[SignatureParameter<'_>], layout: &[InputElement]) -> Result<Self> {
        if layout.len() > 32 {
            return Err(invalid("more than 32 input elements"));
        }
        // Check the original link before any capability decline. In mixed
        // mode an unsupported format may select the reference compiler,
        // which can synthesize a missing input.
        let mut rates = [None; 32];
        let mut seen = BTreeSet::new();
        for e in layout {
            let slot = e.input_slot as usize;
            if slot >= rates.len() {
                return Err(invalid(format!("vertex input slot {slot}")));
            }
            if e.semantic_name.is_empty()
                || !e.semantic_name.is_ascii()
                || e.semantic_name.contains('\0')
            {
                return Err(invalid("invalid input layout semantic"));
            }
            if e.input_slot_class > 1 || (e.input_slot_class == 0 && e.instance_data_step_rate != 0)
            {
                return Err(invalid(format!(
                    "invalid input classification in slot {slot}"
                )));
            }
            let rate = (e.input_slot_class, e.instance_data_step_rate);
            if rates[slot].replace(rate).is_some_and(|r| r != rate) {
                return Err(invalid(format!(
                    "conflicting instance rates in slot {slot}"
                )));
            }
            if !seen.insert((e.semantic_name.to_ascii_lowercase(), e.semantic_index)) {
                return Err(invalid("duplicate input layout semantic"));
            }
        }
        let mut linked = Vec::with_capacity(inputs.len());
        let mut unsupported_system = None;
        for p in inputs {
            if p.system_value_type != 0
                || p.semantic_name
                    .get(..3)
                    .is_some_and(|s| s.eq_ignore_ascii_case("SV_"))
            {
                let system = if p.matches("SV_VertexID", 0) {
                    6
                } else if p.matches("SV_InstanceID", 0) {
                    8
                } else {
                    unsupported_system = Some(p);
                    continue;
                };
                if p.system_value_type != system {
                    return Err(invalid(format!("invalid vertex system input {p:?}")));
                }
                if p.component_type != 1
                    || p.mask.count_ones() != 1
                    || p.stream != 0
                    || p.min_precision != 0
                {
                    unsupported_system = Some(p);
                }
                continue;
            }
            let index = layout
                .iter()
                .position(|e| p.matches(&e.semantic_name, e.semantic_index))
                .ok_or_else(|| {
                    invalid(format!(
                        "missing vertex input {}{}",
                        p.semantic_name, p.semantic_index
                    ))
                })?;
            linked.push((p, index));
        }
        if let Some(p) = unsupported_system {
            return Err(unsupported(format!("vertex system input {p:?}")));
        }
        let mut next = [0u32; 24];
        let mut fields = Vec::with_capacity(layout.len());
        for e in layout {
            let slot = e.input_slot as usize;
            if slot >= next.len() {
                return Err(unsupported(format!("vertex input slot {slot}")));
            }
            let (kind, lanes, bytes) = format(e.format)?;
            let size = lanes * bytes;
            let align = size.min(4);
            let offset = if e.aligned_byte_offset == u32::MAX {
                next[slot]
                    .checked_next_multiple_of(align)
                    .ok_or_else(|| invalid("vertex offset overflow"))?
            } else {
                e.aligned_byte_offset
            };
            if offset % align != 0 {
                return Err(invalid(format!("misaligned vertex element in slot {slot}")));
            }
            next[slot] = offset
                .checked_add(size)
                .ok_or_else(|| invalid("vertex offset overflow"))?;
            fields.push((e, offset, kind, lanes, bytes));
        }
        let mut out = Self {
            slots: 0,
            bytes: [0; 32 * 16],
        };
        let mut registers = 0u32;
        for (p, index) in linked {
            if p.min_precision != 0
                || p.stream != 0
                || p.register >= 32
                || !matches!(p.mask, 1 | 3 | 7 | 15)
                || registers & (1 << p.register) != 0
            {
                return Err(unsupported(format!("vertex register layout {p:?}")));
            }
            registers |= 1 << p.register;
            let (e, offset, kind, lanes, bytes) = fields[index];
            let component = match kind {
                Format::Uint => 1,
                Format::Sint => 2,
                _ => 3,
            };
            if component != p.component_type {
                return Err(unsupported(format!(
                    "vertex reinterpretation for {}{}",
                    p.semantic_name, p.semantic_index
                )));
            }
            out.slots |= 1 << e.input_slot;
            let words = [
                e.input_slot | (e.input_slot_class << 31),
                offset,
                e.instance_data_step_rate,
                kind as u32 | (lanes << 8) | (bytes << 16),
            ];
            let base = p.register as usize * 16;
            for (i, w) in words.iter().enumerate() {
                out.bytes[base + i * 4..base + i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos() -> SignatureParameter<'static> {
        SignatureParameter {
            semantic_name: "Position",
            semantic_index: 2,
            system_value_type: 0,
            component_type: 3,
            register: 3,
            stream: 0,
            min_precision: 0,
            mask: 15,
            read_write_mask: 15,
        }
    }
    fn element() -> InputElement {
        InputElement {
            semantic_name: "POSITION".into(),
            semantic_index: 2,
            format: 16,
            input_slot: 7,
            aligned_byte_offset: u32::MAX,
            input_slot_class: 1,
            instance_data_step_rate: 3,
        }
    }

    #[test]
    fn layout_tracks_registers_slots_and_append_alignment() {
        let unused = InputElement {
            semantic_index: 0,
            format: 61,
            ..element()
        };
        let fetch = VertexFetch::resolve(&[pos()], &[unused, element()]).unwrap();
        assert_eq!(fetch.slots, 1 << 7);
        let words: Vec<_> = fetch.bytes()[48..64]
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(words, [0x8000_0007, 4, 3, 0x040203]);
        assert!(fetch.bytes()[..48]
            .iter()
            .chain(&fetch.bytes()[64..])
            .all(|b| *b == 0));
        let id_only = include_bytes!("../../../tests/fixtures/entry_v2.vs.dxil");
        assert_eq!(VertexFetch::new(id_only, &[]).unwrap().slots, 0);
    }

    #[test]
    fn rejects_missing_ambiguous_or_unrepresentable_ia() {
        let bad = |e: &[InputElement]| VertexFetch::resolve(&[pos()], e).unwrap_err();
        assert!(bad(&[]).to_string().contains("missing vertex input"));
        assert!(bad(&[element(), element()])
            .to_string()
            .contains("duplicate"));
        for format in [0, 29, 42, 55, u32::MAX] {
            assert!(bad(&[InputElement {
                format,
                ..element()
            }])
            .is_unsupported());
        }
        for aligned_byte_offset in [3, u32::MAX - 3] {
            assert!(!bad(&[InputElement {
                aligned_byte_offset,
                ..element()
            }])
            .is_unsupported());
        }
        assert!(bad(&[InputElement {
            input_slot: 24,
            ..element()
        }])
        .is_unsupported());
        assert!(!bad(&[InputElement {
            input_slot: 32,
            ..element()
        }])
        .is_unsupported());
        let fake_id = SignatureParameter {
            semantic_name: "SV_VertexID",
            semantic_index: 0,
            ..pos()
        };
        assert!(!VertexFetch::resolve(&[fake_id], &[])
            .unwrap_err()
            .is_unsupported());
        assert!(!bad(&[
            element(),
            InputElement {
                semantic_index: 3,
                instance_data_step_rate: 0,
                ..element()
            }
        ])
        .is_unsupported());
    }
}
