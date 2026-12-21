//! Read the original signatures, including packed registers and unused
//! signature rows. Stage declarations identify the active lanes and the
//! pixel interpolation mode. Keep both views for linkage and diagnostics.
use super::operand::Local;
use super::Error::{Invalid, Unsupported};
use super::{Error, Scalar, Translation};
use crate::{
    dxbc::Container,
    signature::{read_signature, SignatureKind},
    ShaderStage,
};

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

pub(super) fn parse(c: &Container<'_>, stage: ShaderStage, input: bool) -> Result<Vec<SignatureElement>, Error> {
    let kind = if input { SignatureKind::Input } else { SignatureKind::Output };
    parse_kind(c, stage, kind)
}

pub(super) fn parse_kind(c: &Container<'_>, stage: ShaderStage, kind: SignatureKind) -> Result<Vec<SignatureElement>, Error> {
    let input = kind == SignatureKind::Input;
    // Compute bytecode may omit both tables entirely. If present, the same
    // checked decoder used for guest reflection must accept each empty table.
    if stage == ShaderStage::Compute
        && !c
            .parts
            .iter()
            .any(|p| matches!((&p.fourcc, input), (b"ISGN" | b"ISG1", true) | (b"OSGN" | b"OSG1" | b"OSG5", false)))
    {
        return Ok(vec![]);
    }
    let rows = read_signature(c, kind).map_err(|e| Invalid(e.to_string()))?;
    let mut out: Vec<SignatureElement> = Vec::with_capacity(rows.len());
    for row in rows {
        let semantic_name = row.semantic_name.to_owned();
        let semantic_index = row.semantic_index;
        let register = row.register;
        let mask = row.mask;
        if row.stream != 0 || row.min_precision != 0 {
            return Err(Unsupported(format!(
                "signature {semantic_name}{semantic_index} stream {} minimum precision {}",
                row.stream, row.min_precision
            )));
        }
        if !semantic_name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Err(Unsupported(format!(
                "semantic {semantic_name:?} cannot be represented as a Metal user attribute"
            )));
        }
        let scalar = match row.component_type {
            1 => Scalar::Uint,
            2 => Scalar::Int,
            3 => Scalar::Float,
            t => return Err(Unsupported(format!("signature component type {t} for {semantic_name}"))),
        };
        // The dedicated vPrim operand has no physical signature register.
        let primitive = matches!(stage, ShaderStage::Geometry | ShaderStage::Hull | ShaderStage::Domain)
            && input
            && register == u32::MAX
            && row.matches("SV_PrimitiveID", 0)
            && row.system_value_type == 7
            && scalar == Scalar::Uint
            && mask == 1;
        let special_output = kind == SignatureKind::Output && register == u32::MAX;
        if !(1..=15).contains(&mask) || (register >= 32 && !special_output && !primitive) {
            return Err(Invalid(format!("invalid signature register or mask for {semantic_name}{semantic_index}")));
        }
        if special_output && !semantic_name.eq_ignore_ascii_case("SV_Depth") {
            return Err(Unsupported(format!("special output {semantic_name}{semantic_index}")));
        }
        if out
            .iter()
            .any(|s| (s.register == register && s.mask & mask != 0) || row.matches(&s.semantic_name, s.semantic_index))
        {
            return Err(Invalid(format!("overlapping signature element {semantic_name}{semantic_index}")));
        }
        out.push(SignatureElement {
            semantic_name,
            semantic_index,
            system_value: row.system_value_type,
            scalar,
            register,
            mask,
            read_write_mask: row.read_write_mask,
            declared_mask: 0,
            interpolation: 0,
        });
    }
    Ok(out)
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
