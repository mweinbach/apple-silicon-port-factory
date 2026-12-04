//! The D3D device advertises exactly 32 lanes. An unconstrained shader can
//! choose that width. An explicit DXIL range must contain it, and the actual
//! Metal pipeline must implement it, including on archive and cache hits.
use super::super::{dxbc, invalid, ir::*, metadata::Metadata, stream, unsupported, Result};
use std::collections::BTreeMap;

pub(super) const WIDTH: u32 = 32;
const UNRESTRICTED: (u32, u32) = (0, u32::MAX);
pub(in super::super) const SHADER_FLAG: u64 = 1 << 19;
pub(in super::super) const FEATURE: u64 = 1 << 14;

/// Device check for a successfully translated native DXIL compute, mesh
/// or amplification shader. Check each original stage separately.
/// Reconstruct it from the original container on cache hits, without DXC,
/// converter discovery, IR import or a change to the serialized shader ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComputeWaveRequirement(bool);

impl ComputeWaveRequirement {
    /// The importer cross-checks both parts. Absent metadata is conservative.
    pub fn from_dxil(dxil: &[u8]) -> Result<Self> {
        let c = dxbc::Container::parse(dxil).map_err(|e| invalid(e.to_string()))?;
        Ok(Self(
            c.part(dxbc::FOURCC_SFI0).is_none()
                || c.feature_flags() & FEATURE != 0
                || c.expected_wave_lane_count() != Some(UNRESTRICTED),
        ))
    }

    /// Pass the final pipeline's threadExecutionWidth (compute),
    /// meshThreadExecutionWidth (mesh) or objectThreadExecutionWidth
    /// (amplification) before use, including re-specializations.
    pub fn check(self, width: usize) -> Result<()> {
        if self.0 && width != WIDTH as usize {
            return Err(unsupported(format!(
                "native DXIL requires {WIDTH} wave lanes, Metal threadExecutionWidth is {width}"
            )));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(in super::super) struct Context {
    pub(super) profile: Option<dxbc::ProgramInfo>,
    size: Option<(u32, u32)>,
    declared: bool,
}

fn size(min: u32, max: u32, preferred: u32) -> Result<(u32, u32)> {
    let valid = |n: u32| (4..=128).contains(&n) && n.is_power_of_two();
    // A zero maximum encodes an exact size in SM 6.8 too. A nonzero
    // preference is a hint inside a genuine range, never a requirement.
    if !valid(min)
        || (max != 0 && (!valid(max) || max <= min))
        || (preferred != 0 && (!valid(preferred) || !(min..=max).contains(&preferred)))
    {
        return Err(invalid(format!("WaveSize({min}, {max}, {preferred})")));
    }
    Ok((min, min.max(max)))
}

pub(in super::super) fn entry(
    md: &Metadata<'_>,
    ir: &Shader,
    profile: dxbc::ProgramInfo,
    props: &mut BTreeMap<u32, u64>,
) -> Result<Context> {
    let word = |id| {
        let v = md.value(id)?;
        if ir.ty(v)? != UINT {
            return Err(invalid("WaveSize requires constant i32 values"));
        }
        ir.uint(v)
    };
    let size = match (props.remove(&11), props.remove(&23)) {
        (None, None) => None,
        (Some(id), None) if matches!(profile.minor, 6 | 7) => {
            let &[exact] = md.node(id)? else {
                return Err(invalid("expected one WaveSize operand"));
            };
            Some(size(word(exact)?, 0, 0)?)
        }
        (None, Some(id)) if profile.minor >= 8 => {
            let &[min, max, pref] = md.node(id)? else {
                return Err(invalid("expected three ranged WaveSize operands"));
            };
            Some(size(word(min)?, word(max)?, word(pref)?)?)
        }
        _ => {
            return Err(invalid(
                "duplicate or profile-incompatible WaveSize metadata",
            ))
        }
    };
    if size.is_some() && profile.kind != dxbc::ProgramKind::Compute {
        return Err(unsupported("WaveSize outside a compute entry"));
    }
    // The common reader consumes the flags property independently. Retain
    // the wave declaration until the function body is available to check.
    let declared = match props.get(&0) {
        Some(&id) => ir.bits(md.value(id)?)? & SHADER_FLAG != 0,
        None => false,
    };
    Ok(Context {
        profile: Some(profile),
        size,
        declared,
    })
}

pub(in super::super) fn check_module(
    ir: &Shader,
    c: &dxbc::Container<'_>,
    module: &stream::Block,
) -> Result<()> {
    if c.part(dxbc::FOURCC_PSV0).is_some()
        && c.expected_wave_lane_count() != Some(ir.wave.size.unwrap_or(UNRESTRICTED))
    {
        return Err(invalid("PSV0 and entry WaveSize disagree"));
    }
    if let Some((min, max)) = ir.wave.size {
        if !(min..=max).contains(&WIDTH) {
            return Err(unsupported(format!(
                "WaveSize {min}..={max} excludes the {WIDTH}-lane target"
            )));
        }
    }
    // IsHelperLane is a pixel query and does not require WaveOps.
    if let Some((i, _)) = super::calls(ir).find(|(_, op)| *op != 221) {
        if !ir.wave.declared {
            return Err(invalid("entry shader flags omit WaveOps").at(i.loc));
        }
        if c.part(dxbc::FOURCC_SFI0).is_some() && c.feature_flags() & FEATURE == 0 {
            return Err(invalid("SFI0 omits WaveOps").at(i.loc));
        }
        // DXC stores this on the function, independently of SFI0. Metal
        // may retire helpers after the last derivative. Do not promise that
        // they remain active through the last wave operation.
        const INCLUDE: &[u8] = b"waveops-include-helper-lanes\0";
        if module.children(10).flat_map(|b| &b.records).any(|r| {
            r.data
                .windows(INCLUDE.len())
                .any(|w| w.iter().copied().eq(INCLUDE.iter().copied().map(u64::from)))
        }) {
            return Err(unsupported("WaveOpsIncludeHelperLanes lifetime").at(i.loc));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_and_container_declarations_are_independent() {
        let c = dxbc::Container::parse(include_bytes!("../fixtures/waves.dxil")).unwrap();
        let bitcode =
            crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
        let module = stream::module(bitcode).unwrap();
        let mut ir = crate::native_dxil::decode::import(&module, &c, c.program().unwrap()).unwrap();
        ir.wave.declared = false;
        let err = check_module(&ir, &c, &module).unwrap_err();
        assert!(!err.is_unsupported() && err.to_string().contains("flags omit WaveOps"));
    }

    #[test]
    fn checked_wave_size_encodings() {
        assert_eq!(size(32, 0, 0).unwrap(), (32, 32));
        assert_eq!(size(4, 128, 64).unwrap(), (4, 128));
        for (min, max, pref) in [
            (0, 0, 0),
            (2, 0, 0),
            (24, 0, 0),
            (32, 32, 0),
            (32, 0, 32),
            (64, 32, 0),
            (32, 256, 0),
            (16, 64, 24),
            (16, 64, 128),
        ] {
            assert!(size(min, max, pref).is_err());
        }
    }
}
