//! Compute the Metal color interface from the output merger. All callers,
//! including offline request reconstruction, must use the same lane numbering.
use super::BlendState;
use crate::format::{info, Num};
use dxil_metal::{FragmentComponent, FragmentProjection, FragmentTarget};
use objc2_metal::{MTLBlendFactor as Factor, MTLBlendOperation as Op};

pub(crate) fn storage_mask(format: u32) -> u8 {
    if format == 65 {
        // A8_UNORM
        8
    } else {
        (1 << crate::format::info(format).channels) - 1
    }
}

/// The output write mask gates storage, not the blend inputs. Even an R-only
/// write can read source alpha. MIN and MAX ignore both factors. Never infer
/// that a ZERO weight removes a source operand (NaN and signed zero matter).
pub(crate) fn targets(blend: &BlendState, rtvs: &[u32]) -> FragmentProjection {
    let mut projection = FragmentProjection::default();
    for (i, (&format, slot)) in rtvs.iter().zip(&mut projection.colors).enumerate() {
        let component = match info(format).num {
            Num::Float | Num::Unorm | Num::Snorm | Num::Srgb => FragmentComponent::Float,
            Num::Uint => FragmentComponent::Uint,
            Num::Sint => FragmentComponent::Sint,
            _ => continue,
        };
        let a = blend.attachments[i];
        // Metal's four write bits are in the reverse order from D3D's.
        let storage = storage_mask(format);
        let mut mask = ((a.write_mask.0 as u8).reverse_bits() >> 4) & storage;
        if format == 42 {
            projection.r32_uint |= 1 << i;
        }
        if a.enabled
            && mask & 7 != 0
            && !matches!(a.op_rgb, Op::Min | Op::Max)
            && [a.src_rgb, a.dst_rgb].iter().any(|f| {
                matches!(
                    *f,
                    Factor::SourceAlpha
                        | Factor::OneMinusSourceAlpha
                        | Factor::SourceAlphaSaturated
                )
            })
        {
            if mask & 8 == 0 {
                projection.blend_alpha_only |= 1 << i;
            }
            mask |= 8;
        }
        // Metal may demand all physical color components at link time even
        // for a narrower write mask. BGRX uses BGRA storage on Metal.
        let physical = if matches!(format, 88 | 93) {
            15
        } else {
            storage
        };
        let width = (u8::BITS - (physical | mask).leading_zeros()) as u8;
        *slot = Some(FragmentTarget {
            component,
            mask,
            width,
        });
    }
    projection
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{blend, blend_state, BlendDesc};

    #[test]
    fn physical_width_and_blend_inputs_are_independent_of_storage_writes() {
        let mut d = BlendDesc::default();
        let a = &mut d.RenderTarget[0];
        a.RenderTargetWriteMask = 15;
        let formats = [41, 16, 26, 10, 88, 65, 42, 0];
        let projection = targets(&blend_state(&d), &formats);
        assert_eq!(projection.r32_uint, 1 << 6);
        assert_eq!(projection.blend_alpha_only, 0);
        let slots = projection.colors;
        assert_eq!(
            slots.map(|s| s.map(|t| (t.mask, t.width))),
            [
                Some((1, 1)),
                Some((3, 2)),
                Some((7, 3)),
                Some((15, 4)),
                Some((7, 4)),
                Some((8, 4)),
                Some((1, 1)),
                None,
            ]
        );
        assert_eq!(slots[6].unwrap().component, FragmentComponent::Uint);

        let a = &mut d.RenderTarget[0];
        a.RenderTargetWriteMask = 5;
        a.BlendEnable = 1;
        a.SrcBlend = blend::ZERO;
        a.DestBlend = blend::INV_SRC_ALPHA;
        a.BlendOp = 1;
        a.SrcBlendAlpha = blend::ONE;
        a.DestBlendAlpha = blend::ZERO;
        a.BlendOpAlpha = 1;
        d.IndependentBlendEnable = 1;
        d.RenderTarget[1].RenderTargetWriteMask = 2;
        let projection = targets(&blend_state(&d), &[41, 16]);
        assert_eq!(projection.blend_alpha_only, 1);
        let slots = projection.colors;
        assert_eq!(
            slots[0],
            Some(FragmentTarget {
                component: FragmentComponent::Float,
                mask: 9,
                width: 4,
            })
        );
        assert_eq!(
            slots[1],
            Some(FragmentTarget {
                component: FragmentComponent::Float,
                mask: 2,
                width: 2,
            })
        );
    }
}
