//! Read the original signatures, including packed registers and unused
//! signature rows. Stage declarations identify the active lanes and the
//! pixel interpolation mode. Keep both views for linkage and diagnostics.
use super::operand::Local;
use super::Error::{Invalid, Unsupported};
use super::{Error, Scalar, Translation};
use crate::{dxbc::Container, ShaderStage};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureElement {
    pub semantic_name: String,
    pub semantic_index: u32,
    pub system_value: u32,
    pub scalar: Scalar,
    pub register: u32,
    pub mask: u8,
    /// Original DXBC mask. Outputs use the inverse convention (never written).
    pub read_write_mask: u8,
    /// Intersection with actual dcl_input/dcl_output operands. Zero means unused.
    pub declared_mask: u8,
    /// D3D interpolation mode from dcl_input_ps, or zero when inapplicable.
    pub interpolation: u32,
}

impl SignatureElement {
    pub(super) fn local(&self, input: bool) -> Local {
        if input {
            Local::Input(self.register)
        } else if self.register == u32::MAX {
            Local::Depth
        } else {
            Local::Output(self.register)
        }
    }

    pub(super) fn varying(&self) -> String {
        format!("pf_{}_{}", self.semantic_name.to_ascii_lowercase(), self.semantic_index)
    }
}

/// Check the native varying contract before linking separately translated
/// stages. A pipeline must select the native pair together (or have no PS).
pub fn validate_pair(vs: &Translation, ps: &Translation) -> Result<(), Error> {
    if vs.reflection.stage != ShaderStage::Vertex || ps.reflection.stage != ShaderStage::Fragment {
        return Err(Invalid("expected vertex and fragment translations".into()));
    }
    for input in ps.inputs.iter().filter(|s| s.system_value == 0 && s.declared_mask != 0) {
        let name = input.varying();
        let matched = vs.outputs.iter().any(|o| {
            if o.system_value != 0
                || o.scalar != input.scalar
                || o.varying() != name
                || o.mask.count_ones() != input.mask.count_ones()
            {
                return false;
            }
            lanes(input.mask).zip(lanes(o.mask)).all(|(i, j)| {
                input.declared_mask & (1 << i) == 0 || (o.declared_mask & !o.read_write_mask) & (1 << j) != 0
            })
        });
        if !matched {
            return Err(Invalid(format!("no matching vertex output for {name} ({:?})", input.scalar)));
        }
    }
    Ok(())
}

pub(super) fn lanes(mask: u8) -> impl Iterator<Item = u8> {
    (0..4).filter(move |i| mask & (1 << i) != 0)
}

pub(super) fn suffix(mask: u8) -> String {
    lanes(mask).map(|i| b"xyzw"[i as usize] as char).collect()
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, Error> {
    let b = data.get(at..at + 4).ok_or_else(|| Invalid("truncated signature".into()))?;
    Ok(u32::from_le_bytes(b.try_into().unwrap()))
}

pub(super) fn parse(c: &Container<'_>, input: bool) -> Result<Vec<SignatureElement>, Error> {
    let mut found = None;
    for part in &c.parts {
        let (stream, precision) = match (&part.fourcc, input) {
            (b"ISGN", true) | (b"OSGN", false) => (false, false),
            (b"OSG5", false) => (true, false),
            (b"ISG1", true) | (b"OSG1", false) => (true, true),
            _ => continue,
        };
        if found.is_some() {
            return Err(Invalid("duplicate signature chunk".into()));
        }
        let data = part.data;
        let count = u32_at(data, 0)? as usize;
        let start = u32_at(data, 4)? as usize;
        let stride = 24 + usize::from(stream) * 4 + usize::from(precision) * 4;
        let end = start + count * stride;
        if start < 8 || end > data.len() || count > 128 {
            return Err(Invalid(format!("invalid signature table offset {start} or count {count}")));
        }
        let mut out: Vec<SignatureElement> = Vec::with_capacity(count);
        for i in 0..count {
            let at = start + i * stride;
            if stream && u32_at(data, at)? != 0 {
                return Err(Unsupported("multiple signature streams".into()));
            }
            let at = at + usize::from(stream) * 4;
            if precision && u32_at(data, at + 24)? != 0 {
                return Err(Unsupported("minimum-precision signature".into()));
            }
            let offset = u32_at(data, at)? as usize;
            let name = data
                .get(offset..)
                .filter(|_| offset >= end)
                .and_then(|b| b.iter().position(|&c| c == 0).map(|n| &b[..n]))
                .ok_or_else(|| {
                    Invalid(format!("signature row {i} has invalid semantic name offset {offset} or no terminator"))
                })?;
            if name.is_empty() || !name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_') {
                return Err(Invalid(format!("invalid signature semantic in row {i}")));
            }
            let semantic_name = String::from_utf8(name.to_vec()).unwrap();
            let semantic_index = u32_at(data, at + 4)?;
            let system_value = u32_at(data, at + 8)?;
            let scalar = match u32_at(data, at + 12)? {
                1 => Scalar::Uint,
                2 => Scalar::Int,
                3 => Scalar::Float,
                t => return Err(Unsupported(format!("signature component type {t} for {semantic_name}"))),
            };
            let register = u32_at(data, at + 16)?;
            let mask = data[at + 20];
            let read_write_mask = data[at + 21];
            if !(1..=15).contains(&mask) || read_write_mask > 15 || (register >= 32 && (input || register != u32::MAX))
            {
                return Err(Invalid(format!("invalid signature register or mask for {semantic_name}{semantic_index}")));
            }
            if out.iter().any(|s| {
                (s.register == register && s.mask & mask != 0)
                    || (s.semantic_index == semantic_index && s.semantic_name.eq_ignore_ascii_case(&semantic_name))
            }) {
                return Err(Invalid(format!("overlapping signature element {semantic_name}{semantic_index}")));
            }
            out.push(SignatureElement {
                semantic_name,
                semantic_index,
                system_value,
                scalar,
                register,
                mask,
                read_write_mask,
                declared_mask: 0,
                interpolation: 0,
            });
        }
        found = Some(out);
    }
    Ok(found.unwrap_or_default())
}

pub(super) fn declare(
    rows: &mut [SignatureElement],
    input: bool,
    local: Local,
    mask: u8,
    system: u32,
    interpolation: u32,
) -> Result<(), Error> {
    let mut covered = 0;
    for row in rows.iter_mut().filter(|s| s.local(input) == local && s.mask & mask != 0) {
        let bits = row.mask & mask;
        let expected = if !input && row.system_value >= 64 { 0 } else { row.system_value };
        if expected != system || row.declared_mask & bits != 0 {
            return Err(Invalid(format!(
                "duplicate or conflicting declaration for {}{} (system {system}, signature {expected})",
                row.semantic_name, row.semantic_index
            )));
        }
        if row.declared_mask != 0 && row.interpolation != interpolation {
            return Err(Unsupported(format!("mixed interpolation within {}", row.semantic_name)));
        }
        row.declared_mask |= bits;
        row.interpolation = interpolation;
        covered |= bits;
    }
    if covered != mask {
        return Err(Invalid(format!("signature does not cover {local:?} mask {mask:#x}")));
    }
    Ok(())
}
