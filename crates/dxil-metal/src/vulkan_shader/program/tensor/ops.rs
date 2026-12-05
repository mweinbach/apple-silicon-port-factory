//! TOSA.001000.1 type combinations and the shape equations in TOSA 1.0.1.
//! Check these both when importing and when opening a stored interface.

use super::{invalid, unsupported, Element, Result, Shape};
use serde::{Deserialize, Serialize};
use Element::*;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Rounding {
    Single,
    Double,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "SCREAMING_SNAKE_CASE", deny_unknown_fields)]
pub enum Operation {
    #[serde(rename = "AVG_POOL2D")]
    AvgPool {
        kernel: [u32; 2],
        stride: [u32; 2],
        pad: [u32; 4],
    },
    #[serde(rename = "CONV2D")]
    Conv {
        pad: [u32; 4],
        stride: [u32; 2],
        dilation: [u32; 2],
        local_bound: bool,
        input_zp: i32,
        weight_zp: i32,
    },
    Cast,
    Rescale {
        scale32: bool,
        rounding: Rounding,
        per_channel: bool,
        input_unsigned: bool,
        output_unsigned: bool,
        multiplier: Vec<i32>,
        shift: Vec<u8>,
        input_zp: i32,
        output_zp: i32,
    },
}

fn spatial(
    input: &Shape,
    output: &Shape,
    kernel: [u32; 2],
    stride: [u32; 2],
    pad: [u32; 4],
    dilation: [u32; 2],
    pool: bool,
) -> Result<()> {
    if input.dimensions.len() != 4
        || output.dimensions.len() != 4
        || input.dimensions[0] != output.dimensions[0]
    {
        return Err(invalid("expected matching NHWC batch dimensions"));
    }
    if kernel
        .iter()
        .chain(&stride)
        .chain(&dilation)
        .any(|&n| n == 0 || n > i32::MAX as u32)
        || pad.iter().any(|&n| n > i32::MAX as u32)
    {
        return Err(invalid("invalid kernel, stride, dilation or padding"));
    }
    for axis in 0..2 {
        let [lo, hi] = [pad[axis * 2], pad[axis * 2 + 1]];
        if pool && (lo >= kernel[axis] || hi >= kernel[axis]) {
            return Err(invalid("empty pooling window at border"));
        }
        let span = i64::from(input.dimensions[axis + 1]) - 1 + i64::from(lo) + i64::from(hi)
            - i64::from(kernel[axis] - 1) * i64::from(dilation[axis]);
        // TOSA idiv_check requires an exact quotient.
        if span != i64::from(output.dimensions[axis + 1] - 1) * i64::from(stride[axis]) {
            return Err(invalid("spatial shape or nonintegral TOSA stride"));
        }
    }
    Ok(())
}

fn valid_zp(ty: Element, unsigned: bool, zp: i32) -> bool {
    match (ty, unsigned) {
        (I8, true) => (0..=255).contains(&zp),
        (I8, false) => (-128..=127).contains(&zp),
        (I16, true) => matches!(zp, 0 | 32768),
        (I16 | I32, false) => zp == 0,
        _ => false,
    }
}

impl Operation {
    /// True if the operation has input-dependent integer REQUIRE predicates.
    pub(super) fn validate(&self, args: &[&Shape], out: &Shape) -> Result<bool> {
        match (self, args) {
            (
                Self::AvgPool {
                    kernel,
                    stride,
                    pad,
                },
                [input],
            ) => {
                spatial(input, out, *kernel, *stride, *pad, [1, 1], true)?;
                if input.element != F32
                    || out.element != F32
                    || input.dimensions[3] != out.dimensions[3]
                {
                    return Err(unsupported("AVG_POOL2D needs matching f32 channels"));
                }
                Ok(false)
            }
            (
                Self::Conv {
                    pad,
                    stride,
                    dilation,
                    input_zp,
                    weight_zp,
                    ..
                },
                [input, weight, bias],
            ) => {
                let [oc, kh, kw, ic] = weight.dimensions[..] else {
                    return Err(invalid("expected OHWI weights"));
                };
                spatial(input, out, [kh, kw], *stride, *pad, *dilation, false)?;
                if input.dimensions[3] != ic
                    || out.dimensions[3] != oc
                    || (bias.dimensions != [oc] && bias.dimensions != [1])
                {
                    return Err(invalid("CONV2D weight or bias shape"));
                }
                match (input.element, weight.element, bias.element, out.element) {
                    (F32, F32, F32, F32) if *input_zp == 0 && *weight_zp == 0 => Ok(false),
                    (I8, I8, I32, I32)
                        if valid_zp(I8, false, *input_zp) && valid_zp(I8, false, *weight_zp) =>
                    {
                        Ok(true)
                    }
                    _ => Err(unsupported("CONV2D types or zero points")),
                }
            }
            (Self::Cast, [input]) => {
                if input.dimensions != out.dimensions
                    || input.element == F32
                    || out.element == F32
                    || input.element == out.element
                {
                    return Err(unsupported(
                        "CAST needs distinct integer types and matching shape",
                    ));
                }
                Ok(false)
            }
            (
                Self::Rescale {
                    scale32,
                    rounding,
                    per_channel,
                    input_unsigned,
                    output_unsigned,
                    multiplier,
                    shift,
                    input_zp,
                    output_zp,
                },
                [input],
            ) => {
                let channels = if *per_channel {
                    *out.dimensions
                        .last()
                        .ok_or_else(|| invalid("missing channel dimension"))?
                        as usize
                } else {
                    1
                };
                if input.dimensions != out.dimensions
                    || multiplier.len() != channels
                    || shift.len() != channels
                    || multiplier
                        .iter()
                        .any(|&m| m < 0 || (!scale32 && m > i16::MAX as i32))
                    || shift.iter().any(|s| !(2..=62).contains(s))
                {
                    return Err(invalid("RESCALE shape, channel count, multiplier or shift"));
                }
                if (!scale32 && *rounding == Rounding::Double)
                    || (*input_unsigned && (*output_unsigned || out.element == I32))
                    || (*output_unsigned && input.element == I32)
                    || !valid_zp(input.element, *input_unsigned, *input_zp)
                    || !valid_zp(out.element, *output_unsigned, *output_zp)
                {
                    return Err(invalid("RESCALE endpoint, rounding or zero point"));
                }
                Ok(true)
            }
            _ => Err(invalid("wrong number of kernel buffers")),
        }
    }
}
