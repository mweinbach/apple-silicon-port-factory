//! Check both descriptions of the interface. DXIL calls address the metadata
//! element and relative row/column. Linked functions exchange packed registers.
use super::super::graphics;
use super::*;
use crate::signature::{read_signature, SignatureKind};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn rows(fields: &[SignatureRow]) -> u32 {
    fields.iter().map(|f| f.register + 1).max().unwrap_or(0)
}

fn count(n: u32) -> Result<u32> {
    if (1..=32).contains(&n) {
        Ok(n)
    } else {
        Err(invalid(format!("control point count {n}")))
    }
}

pub(super) fn factor(f: &SignatureRow) -> Option<u32> {
    match f.kind {
        25 => Some(f.index),
        26 => Some(4 + f.index),
        _ => None,
    }
}

fn mask(f: &SignatureRow) -> u32 {
    ((1 << f.width) - 1) << f.column
}

impl Interface {
    pub(in crate::native_dxil) fn parse(
        md: &Metadata<'_>,
        ir: &Shader,
        kind: dxbc::ProgramKind,
        signatures: u64,
        props: &mut BTreeMap<u32, u64>,
    ) -> Result<Self> {
        let &[input, output, patch] = md.node(signatures)? else {
            return Err(invalid("expected input, output and patch signatures"));
        };
        let u = |id| md.uint(ir, id);
        let (phase, domain, inputs) = if kind == dxbc::ProgramKind::Hull {
            let state = props
                .remove(&3)
                .ok_or_else(|| invalid("missing hull state"))?;
            let &[pc, n, m, d, partition, topology, limit] = md.node(state)? else {
                return Err(invalid("expected seven hull state fields"));
            };
            let limit = md.value(limit)?;
            if ir.ty(limit)? != FLOAT {
                return Err(invalid("expected float max tessellation factor"));
            }
            let h = Hull {
                patch: md.value(pc)?,
                outputs: count(u(m)?)?,
                partition: u(partition)?,
                topology: u(topology)?,
                limit: f32::from_bits(ir.uint(limit)?),
            };
            let domain = u(d)?;
            if !(1..=4).contains(&h.partition) || !(1.0..=64.0).contains(&h.limit) {
                return Err(invalid(format!(
                    "partition {} or max factor {}",
                    h.partition, h.limit
                )));
            }
            mesh_entry(h.topology)?;
            if h.topology != 1 && (domain == 1) != (h.topology == 2) {
                return Err(invalid(
                    "line topology requires the isoline domain and conversely",
                ));
            }
            (Phase::Hull(h), domain, count(u(n)?)?)
        } else {
            let state = props
                .remove(&2)
                .ok_or_else(|| invalid("missing domain state"))?;
            let &[d, n] = md.node(state)? else {
                return Err(invalid("expected two domain state fields"));
            };
            (Phase::Domain, u(d)?, count(u(n)?)?)
        };
        if !(1..=3).contains(&domain) {
            return Err(invalid(format!("tessellator domain {domain}")));
        }
        let t = Self {
            phase,
            domain,
            inputs,
            input: graphics::signature_rows(md, ir, input)?,
            output: graphics::signature_rows(md, ir, output)?,
            patch: graphics::signature_rows(md, ir, patch)?,
        };
        t.validate(&t.input, SignatureKind::Input)?;
        t.validate(&t.output, SignatureKind::Output)?;
        let factors = t.validate(&t.patch, SignatureKind::PatchConstant)?;
        if let Phase::Hull(h) = phase {
            let expected = match domain {
                1 => 0b11,
                2 => 0b1_0111,
                _ => 0b11_1111,
            };
            if factors != expected {
                return Err(invalid(format!(
                    "incomplete domain {domain} factors {factors:#x}"
                )));
            }
            if rows(&t.output) * h.outputs > CONTROL_ROWS {
                return Err(unsupported(
                    "hull control points exceed Metal object payload",
                ));
            }
        }
        Ok(t)
    }

    pub(super) fn validate(&self, fields: &[SignatureRow], kind: SignatureKind) -> Result<u32> {
        let patch = kind == SignatureKind::PatchConstant;
        let mut occupied = [0u32; 32];
        let mut names = BTreeSet::new();
        let mut factors = 0;
        for f in fields {
            let tag = || format!("{}{}", f.name, f.index);
            if f.stream != 0 || !matches!(f.component, 4 | 5 | 9) || f.interpolation > 7 {
                return Err(unsupported(format!("tessellation signature {f:?}")));
            }
            if f.register >= 32 || f.column >= 4 || f.column + f.width > 4 {
                return Err(invalid(format!("{} register or column", tag())));
            }
            let lanes = &mut occupied[f.register as usize];
            if *lanes & mask(f) != 0 || !names.insert(graphics::varying(&f.name, f.index)?) {
                return Err(invalid(format!("overlapping or duplicate {}", tag())));
            }
            *lanes |= mask(f);
            let name = f.name.to_ascii_uppercase();
            match (patch, f.kind, name.as_str()) {
                (_, 0, n) if !n.starts_with("SV_") => (),
                (false, 3, "SV_POSITION") if f.component == 9 && f.width == 4 && f.index == 0 => (),
                (false, 4, "SV_RENDERTARGETARRAYINDEX") | (false, 5, "SV_VIEWPORTARRAYINDEX")
                    if kind == SignatureKind::Output
                        && matches!(self.phase, Phase::Domain)
                        && f.component == 5
                        && f.width == 1
                        && f.index == 0 =>
                {
                    ()
                }
                (true, 25, "SV_TESSFACTOR") | (true, 26, "SV_INSIDETESSFACTOR") => {
                    let count = if f.kind == 25 {
                        self.domain + 1
                    } else {
                        self.domain - 1
                    };
                    if f.index >= count || f.component != 9 || f.width != 1 || f.interpolation != 0
                    {
                        return Err(invalid(format!(
                            "invalid {} for domain {}",
                            tag(),
                            self.domain
                        )));
                    }
                    factors |= 1 << factor(f).unwrap();
                }
                _ => {
                    return Err(unsupported(format!(
                        "{} tessellation semantic kind {}",
                        tag(),
                        f.kind
                    )))
                }
            }
        }
        Ok(factors)
    }

    fn system(&self, f: &SignatureRow) -> u32 {
        match (f.kind, self.domain) {
            (3, _) => 1,
            (4 | 5, _) => f.kind,
            (25, 1) => 16 - f.index, // isoline density first, detail second
            (25, 2) => 13,
            (26, 2) => 14,
            (25, 3) => 11,
            (26, 3) => 12,
            _ => 0,
        }
    }

    pub(in crate::native_dxil) fn check_container(
        &self,
        c: &dxbc::Container<'_>,
    ) -> Result<(u8, u64)> {
        for (kind, fields) in [
            (SignatureKind::Input, &self.input),
            (SignatureKind::Output, &self.output),
            (SignatureKind::PatchConstant, &self.patch),
        ] {
            let table = read_signature(c, kind).map_err(|e| invalid(e.to_string()))?;
            if table.len() != fields.len() {
                return Err(invalid(format!(
                    "{kind:?} signature length disagrees with DXIL"
                )));
            }
            let mut seen = BTreeSet::new();
            for p in table {
                let f = fields
                    .iter()
                    .find(|f| p.matches(&f.name, f.index))
                    .ok_or_else(|| invalid(format!("{kind:?} semantic disagrees with DXIL")))?;
                if p.min_precision != 0 || p.stream != 0 {
                    return Err(unsupported(
                        "minimum precision or stream in tessellation signature",
                    ));
                }
                let component = match f.component {
                    4 => 2,
                    5 => 1,
                    _ => 3,
                };
                if !seen.insert((f.id, f.row))
                    || p.component_type != component
                    || p.system_value_type != self.system(f)
                    || p.register != f.register
                    || u32::from(p.mask) != mask(f)
                {
                    return Err(invalid(format!(
                        "{kind:?} {}{} packing disagrees with DXIL",
                        f.name, f.index
                    )));
                }
            }
        }
        let stage = if matches!(self.phase, Phase::Domain) {
            4
        } else {
            3
        };
        if self.output.iter().any(|f| matches!(f.kind, 4 | 5))
            && c.part(dxbc::FOURCC_SFI0).is_some()
            && c.feature_flags() & 0x2000 == 0
        {
            return Err(invalid("SFI0 omits domain viewport or layer output"));
        }
        if let Some(p) = c.part(dxbc::FOURCC_PSV0) {
            let word = |n: usize| -> Result<u32> {
                let bytes = p
                    .get(n..n + 4)
                    .ok_or_else(|| invalid("short tessellation PSV0"))?;
                Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
            };
            let mismatch = match self.phase {
                Phase::Hull(h) | Phase::Patch(h) => {
                    word(8)? != h.outputs || word(16)? != h.topology
                }
                // The position flag is one byte, followed by padding.
                Phase::Domain => {
                    (word(8)? & 255) != u32::from(self.output.iter().any(|f| f.kind == 3))
                }
            };
            if mismatch || word(4)? != self.inputs || word(12)? != self.domain {
                return Err(invalid("PSV0 disagrees with tessellation state"));
            }
        }
        Ok((stage, 0x2000 | 0x4))
    }
}
