//! DXIL 1.6 ResourceProperties. A declared handle must agree with metadata.
//! A direct handle has no declaration, so its checked annotation is the type.
use super::super::raster_order::ANNOTATION;
use super::{invalid, unsupported, Class, Kind, ResourceAccess, Result};

// Bit 15 denotes comparison only on sampler annotations.
pub(super) const COMPARISON: u32 = 1 << 15;

pub(in super::super) fn view_kind(class: Class, shape: u32, detail: u32) -> Result<Kind> {
    match shape {
        10 => super::super::typed_buffer::kind(detail),
        11 if detail == 0 => Ok(Kind::Raw),
        12 if (4..=2048).contains(&detail) && detail % 4 == 0 => {
            Ok(Kind::Structured { stride: detail })
        }
        12 => Err(unsupported(format!("structure stride {detail}"))),
        1 | 2 | 4 | 5 | 6 | 7 | 9 => {
            let component = detail;
            if !matches!(component, 4 | 5 | 9 | 13 | 14) {
                return Err(unsupported(format!("texture component {component}")));
            }
            Ok(match shape {
                1 => Kind::Texture1d { component },
                2 => Kind::Texture2d { component },
                4 => Kind::Texture3d { component },
                6 => Kind::Texture1dArray { component },
                7 => Kind::Texture2dArray { component },
                5 if class == Class::Srv => Kind::TextureCube { component },
                9 if class == Class::Srv => Kind::TextureCubeArray { component },
                _ => return Err(invalid("cube UAV")),
            })
        }
        _ => Err(unsupported(format!("resource kind {shape}"))),
    }
}

pub(super) fn check(r: &ResourceAccess, basic: u32, detail: u32) -> Result<()> {
    // Bits 8..11 may specify stronger base alignment. We never use it to
    // widen accesses. All other bits (including coherency and counters) matter.
    let expected = r.kind.dxil()
        | if r.class == Class::Uav {
            // A data-only annotation may omit the counter. The update
            // verifier checks bit 15 on the specific SSA handle.
            1 << 12
                | if r.raster_ordered { ANNOTATION } else { 0 }
                | (r.globally_coherent as u32) << 14
                | if r.counter { basic & (1 << 15) } else { 0 }
        } else if r.kind == Kind::Sampler && r.comparison {
            COMPARISON
        } else {
            0
        };
    let mask = if matches!(
        r.kind,
        Kind::AccelerationStructure | Kind::Sampler | Kind::ConstantBuffer { .. }
    ) {
        0
    } else {
        0xf00
    };
    let matches = match r.kind {
        Kind::ConstantBuffer { bytes } => detail == bytes,
        Kind::Structured { stride } => detail == stride,
        Kind::Sampler | Kind::Raw | Kind::AccelerationStructure => detail == 0,
        kind => {
            let component = match kind {
                Kind::TypedBuffer { component } => Some(component),
                _ => kind.texture_component(),
            };
            component == Some(detail & 255) && (1..=4).contains(&(detail >> 8))
        }
    };
    if basic & !mask != expected || !matches {
        return Err(invalid(format!(
            "annotation ({basic:#x}, {detail:#x}) disagrees with {r:?}"
        )));
    }
    Ok(())
}

pub(super) fn direct(basic: u32, detail: u32) -> Result<(Class, Kind)> {
    if basic & !0x1ffff != 0 {
        return Err(invalid("reserved direct heap annotation bits"));
    }
    if basic & 255 == 14 && basic & COMPARISON != 0 {
        if basic != (14 | COMPARISON) || detail != 0 {
            return Err(invalid("malformed direct comparison sampler annotation"));
        }
        return Ok((Class::Sampler, Kind::Sampler));
    }
    if basic & ANNOTATION != 0 && basic & (1 << 12) == 0 {
        return Err(invalid("raster order on a non-UAV heap handle"));
    }
    if basic & (1 << 16) != 0 {
        return Err(unsupported("reorder-coherent direct heap annotation"));
    }
    let shape = basic & 255;
    let class = if basic & (1 << 12) != 0 {
        Class::Uav
    } else {
        Class::Srv
    };
    match shape {
        13 if basic == 13 && (1..=65536).contains(&detail) => {
            Ok((Class::Cbv, Kind::ConstantBuffer { bytes: detail }))
        }
        14 if basic == 14 && detail == 0 => Ok((Class::Sampler, Kind::Sampler)),
        13 | 14 => Err(invalid("malformed direct CBV or sampler annotation")),
        11 if detail != 0 => Err(invalid("unexpected raw buffer annotation payload")),
        16 if basic == 16 && detail == 0 => Ok((Class::Srv, Kind::AccelerationStructure)),
        16 => Err(invalid("malformed direct acceleration structure SRV annotation")),
        _ => {
            let detail = if matches!(shape, 1 | 2 | 4 | 5 | 6 | 7 | 9 | 10) {
                if !(1..=4).contains(&(detail >> 8)) {
                    return Err(invalid(
                        "invalid direct typed component count or sample fields",
                    ));
                }
                detail & 255
            } else {
                detail
            };
            let kind = view_kind(class, shape, detail)?;
            super::super::memory::uav::check(
                class,
                kind,
                basic & (1 << 14) != 0,
                basic & (1 << 15) != 0,
            )?;
            Ok((class, kind))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_mode_is_specific_to_sampler_annotations() {
        let sampler = 14 | COMPARISON;
        for (basic, detail) in [(sampler, 1), (sampler | 0x1000, 0)] {
            let error = direct(basic, detail).unwrap_err();
            assert!(error
                .to_string()
                .contains("malformed direct comparison sampler"));
        }
        // Bit 15 on a UAV would require a different contract.
        assert!(direct(2 | 0x1000 | COMPARISON, 0x105)
            .unwrap_err()
            .to_string().contains("counter requires a structured buffer"));
    }
}
