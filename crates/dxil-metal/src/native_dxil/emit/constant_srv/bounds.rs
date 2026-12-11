//! A static read-only table stores its byte size in the low 32 bits of
//! slot.meta. Keep byte and record tests in that domain. Never narrow the
//! address or form the pointer until the corresponding access fits.
use super::{invalid, Id, Inst, Kind, Plan, Result, Shader};
use std::fmt::Write;

#[derive(Clone, Copy)]
pub(in crate::native_dxil::emit) enum Bounds {
    Bytes,
    Field { stride: u32, offset: u32 },
    Record { stride: u32 },
}

impl Bounds {
    // ConstantSrvs has already checked the handle, stride and live mask.
    pub(super) fn derive(ir: &Shader, plan: &Plan, i: &Inst, id: Id, kind: Kind) -> Option<Self> {
        match kind {
            Kind::Raw => Some(Self::Bytes),
            Kind::Structured { stride } => match plan.record_reads.leader(id) {
                Some(true) => Some(Self::Record { stride }),
                Some(false) => None,
                None => {
                    let offset = ir.uint(i.args[2]).ok()?;
                    let mask = *plan.load_lanes.get(&id)?;
                    let end = offset.checked_add((mask.checked_ilog2()? + 1) * 4)?;
                    (offset % 4 == 0 && end <= stride).then_some(Self::Field { stride, offset })
                }
            },
            _ => None,
        }
    }

    pub(in crate::native_dxil::emit) fn record(
        self,
        s: &mut String,
        index: &str,
        width: u32,
    ) -> Result<()> {
        let Self::Record { stride } = self else {
            return Err(invalid("expected a complete constant SRV record"));
        };
        if stride != width {
            return Err(invalid("constant SRV record stride changed"));
        }
        // (index + 1) * stride <= size iff index < floor(size / stride).
        writeln!(
            s,
            "    uint pf_element = {index};
    bool valid = (p != nullptr) & (pf_element < uint(size) / {stride}u);
    constant uint* record = valid ? p + (pf_element * {}u) : pf_invalid_field;",
            stride / 4
        )
        .unwrap();
        Ok(())
    }

    pub(in crate::native_dxil::emit) fn base(self, s: &mut String, index: &str) -> Result<()> {
        match self {
            Self::Bytes => {
                // Count available *bytes* before dividing. In particular,
                // an unaligned final byte does not imply a complete word.
                writeln!(
                    s,
                    "    uint pf_byte = {index};
    uint pf_room = (uint(size) - min(pf_byte, uint(size))) >> 2;"
                )
                .unwrap();
            }
            Self::Field { .. } => writeln!(s, "    uint pf_element = {index};").unwrap(),
            Self::Record { .. } => return Err(invalid("constant SRV record split into words")),
        }
        Ok(())
    }

    pub(in crate::native_dxil::emit) fn load(self, lane: u32) -> Result<String> {
        let (fits, address) = match self {
            Self::Bytes => (
                format!("pf_room > {lane}u"),
                format!("(pf_byte >> 2) + {lane}u"),
            ),
            Self::Field { stride, offset } => {
                // For a field ending at byte E, keep the original per-word
                // limit i * stride + E <= size, even in a short final record.
                let end = offset + 4 * (lane + 1);
                if end > stride {
                    return Err(invalid("constant SRV field exceeds stride"));
                }
                (
                    format!("(uint(size) >= {end}u) & (pf_element <= (uint(size) - min(uint(size), {end}u)) / {stride}u)"),
                    format!("pf_element * {}u + {}u", stride / 4, end / 4 - 1),
                )
            }
            Self::Record { .. } => return Err(invalid("a grouped record requires its own load")),
        };
        Ok(format!(
            "*(((p != nullptr) & ({fits})) ? p + ({address}) : &pf_invalid_word)"
        ))
    }
}
