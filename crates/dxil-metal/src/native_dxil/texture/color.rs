//! A checked line still samples a full texture. Interpolate only the
//! common prefix of components actually consumed by the program.
use super::{Id, Op, Shader};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::native_dxil) enum GradientColor {
    Red,
    Rg,
    Rgb,
    #[default]
    Rgba,
}

impl GradientColor {
    // Inspect every use in the original graph, including phi edges and
    // users later folded by another pass. A dynamic private channel load
    // originates from extracts of all four lanes and cannot narrow.
    pub(in crate::native_dxil) fn required(ir: &Shader, gradients: &BTreeSet<Id>) -> Self {
        let mut last = None;
        for block in &ir.blocks {
            if block
                .exit
                .operand()
                .is_some_and(|id| gradients.contains(&id))
            {
                return Self::Rgba;
            }
            for i in &block.code {
                if !i.args.iter().any(|id| gradients.contains(id)) {
                    continue;
                }
                let (Op::Extract(k @ 0..=2), [_]) = (&i.op, i.args.as_slice()) else {
                    return Self::Rgba;
                };
                last = Some(last.map_or(*k, |n: u32| n.max(*k)));
            }
        }
        match last {
            Some(0) => Self::Red,
            Some(1) => Self::Rg,
            Some(2) => Self::Rgb,
            _ => Self::Rgba,
        }
    }

    pub(in crate::native_dxil) fn msl(self) -> &'static str {
        match self {
            Self::Red => "float",
            Self::Rg => "float2",
            Self::Rgb => "float3",
            Self::Rgba => "float4",
        }
    }

    pub(super) fn apply(self) -> &'static str {
        if self == Self::Rgba {
            "pf_short_apply"
        } else {
            "pf_short_color"
        }
    }

    pub(in crate::native_dxil) fn suffix(self) -> &'static str {
        match self {
            Self::Red => ".x",
            Self::Rg => ".xy",
            Self::Rgb => ".xyz",
            Self::Rgba => "",
        }
    }
}
