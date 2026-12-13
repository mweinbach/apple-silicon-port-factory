// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{surface.c,d3dx_helpers.c,
// d3dx_helpers.h,d3dx9_private.h,tests/surface.c,tests/d3dx9_test_images.h}.
// Copyright (C) 2002 Raphael Junqueira, 2008 David Adam, 2008-2010
// Tony Wasserka, 2012 Józef Kucia, 2024-2025 Connor McAdams for
// CodeWeavers. See LICENSE-LGPL-2.1.
//! CPU DXT1–5 compression and decompression for D3DX surface and volume transfers.
//!
//! Block layout follows Microsoft Learn, Direct3D 9, "Opaque and 1-Bit
//! Alpha Textures" and "Textures with Alpha Channels". The endpoint fit
//! below minimizes squared RGB error for the current selector assignment.
//! DXT is lossy and permits multiple valid representations of a block.

use super::image::{
    D3DERR_INVALIDCALL, D3DFMT_DXT1, D3DFMT_DXT2, D3DFMT_DXT3, D3DFMT_DXT4, D3DFMT_DXT5,
};
use super::surface_load::storage;
use crate::types::HRESULT;

type Rgba = [u8; 4];
type Rgb = [u8; 3];

// Direct3D 9 DXT1..5, 4x4 texels per block. DXT2 and DXT4 store colors
// premultiplied by alpha. Undo this before interpolation and key matching.
/// Read a single pixel from a validated DXT block. Callers must pass an
/// exact 8-byte BC1 or 16-byte BC2/3 block and a texel index under 16.
pub(crate) fn dxt_pixel(code: u32, block: &[u8], texel: usize) -> [f32; 4] {
    let c = &block[block.len() - 8..];
    let first = u16::from_le_bytes([c[0], c[1]]);
    let second = u16::from_le_bytes([c[2], c[3]]);
    // Keep the 565 endpoint precision during interpolation and
    // unpremultiplication. Rounding to RGBA8 first changes key matches.
    let rgb = |v: u16| {
        [
            (v >> 11) as f32 / 31.,
            ((v >> 5) & 63) as f32 / 63.,
            (v & 31) as f32 / 31.,
        ]
    };
    let a = rgb(first);
    let b = rgb(second);
    let i = (c[4 + texel / 4] >> (texel % 4 * 2)) & 3;
    let three = code == D3DFMT_DXT1 && first <= second;
    if three && i == 3 {
        return [0.; 4];
    }
    let alpha = match code {
        D3DFMT_DXT1 => 255,
        D3DFMT_DXT2 | D3DFMT_DXT3 => ((block[texel / 2] >> (texel % 2 * 4)) & 15) * 17,
        _ => {
            let mut bits = [0u8; 8];
            bits.copy_from_slice(&block[..8]);
            let index = ((u64::from_le_bytes(bits) >> (16 + texel * 3)) & 7) as usize;
            alpha_table(block[0], block[1])[index]
        }
    };
    let premultiplied = matches!(code, D3DFMT_DXT2 | D3DFMT_DXT4);
    if premultiplied && alpha == 0 {
        return [0.; 4];
    }
    let mut color = [0.; 4];
    for k in 0..3 {
        let value = match i {
            0 => a[k],
            1 => b[k],
            2 if three => (a[k] + b[k]) * 0.5,
            2 => (2. * a[k] + b[k]) / 3.,
            _ => (a[k] + 2. * b[k]) / 3.,
        };
        color[k] = if premultiplied {
            value * 255. / alpha as f32
        } else {
            value
        };
    }
    color[3] = alpha as f32 / 255.;
    color
}

fn pack([r, g, b]: Rgb) -> u16 {
    let channel = |v: u8, n: u16| (u16::from(v) * n + 127) / 255;
    (channel(r, 31) << 11) | (channel(g, 63) << 5) | channel(b, 31)
}

fn expand(value: u16) -> Rgb {
    let channel = |v: u16, n: u16| ((v * 255 + n / 2) / n) as u8;
    [
        channel(value >> 11, 31),
        channel((value >> 5) & 63, 63),
        channel(value & 31, 31),
    ]
}

fn rgb_error(a: Rgb, b: Rgb) -> u32 {
    let mut sum = 0;
    for i in 0..3 {
        let d = i32::from(a[i]) - i32::from(b[i]);
        sum += (d * d) as u32;
    }
    sum
}

// Seed the fit with two actual colors near the ends of the block's
// longest color axis. Transparent BC1 texels have no color contribution.
fn endpoints(block: &[Rgb; 16], transparent: u16) -> [u16; 2] {
    let mut extremes = [[(i32::MAX, 0usize), (i32::MIN, 0usize)]; 4];
    for (i, rgb) in block.iter().enumerate() {
        if transparent & (1 << i) != 0 {
            continue;
        }
        let [r, g, b] = rgb.map(i32::from);
        for (pair, t) in extremes
            .iter_mut()
            .zip([r + g + b, r + g - b, r - g + b, r - g - b])
        {
            if t < pair[0].0 {
                pair[0] = (t, i);
            }
            if t > pair[1].0 {
                pair[1] = (t, i);
            }
        }
    }
    let mut result = [0; 2];
    let mut best = None;
    for [low, high] in extremes {
        let [a, b] = [block[low.1], block[high.1]];
        let distance = rgb_error(a, b);
        if best.is_none_or(|n| distance > n) {
            result = [pack(a), pack(b)];
            best = Some(distance);
        }
    }
    result
}

#[derive(Clone, Copy)]
struct Colors {
    first: u16,
    second: u16,
    selectors: u32,
    error: u32,
}

fn assign(block: &[Rgb; 16], transparent: u16, mut pair: [u16; 2]) -> Colors {
    let three = transparent != 0;
    pair.sort_unstable();
    if !three {
        pair.swap(0, 1);
        // In BC1 endpoint ordering selects the interpolation mode.
        if pair[0] == pair[1] {
            if pair[1] > 0 {
                pair[1] -= 1;
            } else {
                pair[0] = 1;
            }
        }
    }
    let [first, second] = pair;
    let [a, b] = pair.map(expand);
    let mix = |x: u16, y: u16| {
        std::array::from_fn(|i| {
            ((u16::from(a[i]) * x + u16::from(b[i]) * y + (x + y) / 2) / (x + y)) as u8
        })
    };
    let palette = [a, b, if three { mix(1, 1) } else { mix(2, 1) }, mix(1, 2)];
    let mut selectors = 0;
    let mut error = 0;
    for (i, &pixel) in block.iter().enumerate() {
        if transparent & (1 << i) != 0 {
            selectors |= 3 << (i * 2);
            continue;
        }
        let mut best = (rgb_error(pixel, palette[0]), 0);
        for (index, &color) in palette
            .iter()
            .enumerate()
            .take(if three { 3 } else { 4 })
            .skip(1)
        {
            let distance = rgb_error(pixel, color);
            if distance < best.0 {
                best = (distance, index as u32);
            }
        }
        selectors |= best.1 << (i * 2);
        error += best.0;
    }
    Colors {
        first,
        second,
        selectors,
        error,
    }
}

// Each selector expresses its color as a weighted combination of two
// endpoints. Solve the two-variable normal equations per color channel,
// then quantize the updated endpoints back to RGB565.
fn refine(block: &[Rgb; 16], transparent: u16, selectors: u32) -> Option<[u16; 2]> {
    let weights = if transparent != 0 {
        [[2, 0], [0, 2], [1, 1], [0, 0]]
    } else {
        [[3, 0], [0, 3], [2, 1], [1, 2]]
    };
    let (mut xx, mut xy, mut yy) = (0, 0, 0);
    let (mut lhs, mut rhs) = ([0; 3], [0; 3]);
    for (i, &color) in block.iter().enumerate() {
        let [x, y] = weights[((selectors >> (i * 2)) & 3) as usize];
        xx += x * x;
        xy += x * y;
        yy += y * y;
        for k in 0..3 {
            let value = (x + y) * i32::from(color[k]);
            lhs[k] += x * value;
            rhs[k] += y * value;
        }
    }
    let det = xx * yy - xy * xy;
    if det <= 0 {
        return None;
    }
    let byte = |n: i32| ((n + det / 2) / det).clamp(0, 255) as u8;
    Some([
        pack(std::array::from_fn(|i| byte(lhs[i] * yy - rhs[i] * xy))),
        pack(std::array::from_fn(|i| byte(rhs[i] * xx - lhs[i] * xy))),
    ])
}

fn color_block(block: &[Rgb; 16], transparent: u16) -> [u8; 8] {
    if transparent == u16::MAX {
        return [0, 0, 0, 0, 255, 255, 255, 255];
    }
    let mut best = assign(block, transparent, endpoints(block, transparent));
    for _ in 0..2 {
        if best.error == 0 {
            break;
        }
        let Some(pair) = refine(block, transparent, best.selectors) else {
            break;
        };
        let candidate = assign(block, transparent, pair);
        if candidate.error >= best.error {
            break;
        }
        best = candidate;
    }
    let mut result = [0; 8];
    result[..2].copy_from_slice(&best.first.to_le_bytes());
    result[2..4].copy_from_slice(&best.second.to_le_bytes());
    result[4..8].copy_from_slice(&best.selectors.to_le_bytes());
    result
}

fn alpha_table(a: u8, b: u8) -> [u8; 8] {
    let n = if a > b { 7u16 } else { 5u16 };
    let mut palette = [a, b, 0, 0, 0, 0, 0, 255];
    for i in 1..n {
        palette[i as usize + 1] = (((n - i) * u16::from(a) + i * u16::from(b) + n / 2) / n) as u8;
    }
    palette
}

/// Decode the unsigned BC3 alpha block shared by BC4 and BC5.
pub(crate) fn decode_alpha_block(block: &[u8; 8]) -> [u8; 16] {
    let table = alpha_table(block[0], block[1]);
    let bits = u64::from_le_bytes(*block) >> 16;
    std::array::from_fn(|i| table[((bits >> (3 * i)) & 7) as usize])
}

/// Encode unsigned BC3 alpha and replace the inputs by their quantized
/// values so premultiplied color data uses the actual stored opacity.
pub(crate) fn encode_alpha_block(alpha: &mut [u8; 16]) -> [u8; 8] {
    // Compare the eight-alpha mode against the six-alpha mode, which
    // reserves two selectors for fully transparent and fully opaque.
    let (mut min, mut max, mut inner_min, mut inner_max) = (255, 0, 255, 0);
    for &value in alpha.iter() {
        min = min.min(value);
        max = max.max(value);
        if value != 0 && value != 255 {
            inner_min = inner_min.min(value);
            inner_max = inner_max.max(value);
        }
    }
    let mut best_error = u32::MAX;
    let mut best_bits = 0;
    for (a, b) in [(max, min), (inner_min, inner_max)] {
        let table = alpha_table(a, b);
        let mut error = 0;
        let mut bits = u64::from(a) | (u64::from(b) << 8);
        for (i, &value) in alpha.iter().enumerate() {
            let mut best = 0;
            for j in 1..8 {
                if table[j].abs_diff(value) < table[best].abs_diff(value) {
                    best = j;
                }
            }
            let d = u32::from(table[best].abs_diff(value));
            error += d * d;
            bits |= (best as u64) << (16 + i * 3);
        }
        if error < best_error {
            best_error = error;
            best_bits = bits;
        }
        if error == 0 {
            break;
        }
    }
    let packed = best_bits.to_le_bytes();
    *alpha = decode_alpha_block(&packed);
    packed
}

fn encode_block(code: u32, rgba: [Rgba; 16], dst: &mut [u8]) {
    let mut alpha = rgba.map(|pixel| pixel[3]);
    let mut transparent = 0u16;
    match code {
        D3DFMT_DXT1 => {
            for (i, value) in alpha.iter().enumerate() {
                if *value < 128 {
                    transparent |= 1 << i;
                }
            }
        }
        D3DFMT_DXT2 | D3DFMT_DXT3 => {
            let mut bits = 0u64;
            for (i, value) in alpha.iter_mut().enumerate() {
                let nibble = (u16::from(*value) + 8) / 17;
                bits |= u64::from(nibble) << (i * 4);
                *value = (nibble * 17) as u8;
            }
            dst[..8].copy_from_slice(&bits.to_le_bytes());
        }
        _ => dst[..8].copy_from_slice(&encode_alpha_block(&mut alpha)),
    }
    let premultiply = matches!(code, D3DFMT_DXT2 | D3DFMT_DXT4);
    let rgb = std::array::from_fn(|i| {
        let [r, g, b, _] = rgba[i];
        [r, g, b].map(|value| {
            if premultiply {
                // Use the alpha actually stored in the block. The decoder
                // divides by this value for DXT2 and DXT4.
                ((u16::from(value) * u16::from(alpha[i]) + 127) / 255) as u8
            } else {
                value
            }
        })
    });
    let start = dst.len() - 8;
    dst[start..].copy_from_slice(&color_block(&rgb, transparent));
}

/// Compress one tightly packed RGBA8 slice. Clamp the border texels of
/// partial blocks, including 1x1 and 2x2 levels of a compressed mip chain.
pub(crate) fn encode_dxt(
    code: u32,
    width: usize,
    height: usize,
    rgba: &[u8],
) -> Result<Vec<u8>, HRESULT> {
    let stride = match code {
        D3DFMT_DXT1 => 8,
        D3DFMT_DXT2 | D3DFMT_DXT3 | D3DFMT_DXT4 | D3DFMT_DXT5 => 16,
        _ => return Err(D3DERR_INVALIDCALL),
    };
    if width == 0
        || height == 0
        || width.checked_mul(height).and_then(|n| n.checked_mul(4)) != Some(rgba.len())
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let blocks = width.div_ceil(4);
    let bytes = blocks
        .checked_mul(height.div_ceil(4))
        .and_then(|n| n.checked_mul(stride))
        .ok_or(D3DERR_INVALIDCALL)?;
    let mut output = storage(bytes)?;
    for (index, dst) in output.chunks_exact_mut(stride).enumerate() {
        let x = index % blocks * 4;
        let y = index / blocks * 4;
        let pixels = std::array::from_fn(|i| {
            let col = (x + i % 4).min(width - 1);
            let row = (y + i / 4).min(height - 1);
            let n = (row * width + col) * 4;
            [rgba[n], rgba[n + 1], rgba[n + 2], rgba[n + 3]]
        });
        encode_block(code, pixels, dst);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(code: u32, block: &[u8], pixel: usize) -> Rgba {
        dxt_pixel(code, block, pixel).map(|v| (v.clamp(0., 1.) * 255.).round() as u8)
    }

    fn close(pixel: Rgba, expected: Rgba, tolerance: Rgba) {
        for i in 0..4 {
            assert!(
                pixel[i].abs_diff(expected[i]) <= tolerance[i],
                "read {pixel:?}, expected {expected:?} within {tolerance:?}"
            );
        }
    }

    #[test]
    fn bc1_binary_alpha_and_selector_order() {
        let colors = [
            [255, 0, 0, 255],
            [0, 255, 0, 128],
            [0, 0, 255, 127],
            [255, 0, 255, 0],
        ];
        let block = encode_dxt(D3DFMT_DXT1, 4, 1, colors.as_flattened()).unwrap();
        assert_eq!(block.len(), 8);
        let first = u16::from_le_bytes([block[0], block[1]]);
        let second = u16::from_le_bytes([block[2], block[3]]);
        assert!(first <= second);
        for row in 0..4 {
            assert_eq!(decode(D3DFMT_DXT1, &block, row * 4), [255, 0, 0, 255]);
            assert_eq!(decode(D3DFMT_DXT1, &block, row * 4 + 1), [0, 255, 0, 255]);
            assert_eq!(decode(D3DFMT_DXT1, &block, row * 4 + 2), [0; 4]);
            assert_eq!(decode(D3DFMT_DXT1, &block, row * 4 + 3), [0; 4]);
        }
        let clear = encode_dxt(D3DFMT_DXT1, 1, 1, &[237, 155, 222, 0]).unwrap();
        assert_eq!(clear, [0, 0, 0, 0, 255, 255, 255, 255]);
    }

    #[test]
    fn block_borders_and_partial_mips() {
        let mut colors = vec![[255, 0, 0, 255]; 5 * 7];
        for i in 0..35 {
            if i % 5 == 4 {
                colors[i] = [0, 0, 255, 255];
            }
            if i / 5 >= 4 {
                colors[i] = [0, 255, 0, 255];
            }
        }
        for code in [
            D3DFMT_DXT1,
            D3DFMT_DXT2,
            D3DFMT_DXT3,
            D3DFMT_DXT4,
            D3DFMT_DXT5,
        ] {
            let result = encode_dxt(code, 5, 7, colors.as_flattened()).unwrap();
            let size = if code == D3DFMT_DXT1 { 8 } else { 16 };
            assert_eq!(result.len(), 4 * size);
            for (index, block) in result.chunks_exact(size).enumerate() {
                for pixel in 0..16 {
                    let x = (index % 2 * 4 + pixel % 4).min(4);
                    let y = (index / 2 * 4 + pixel / 4).min(6);
                    assert_eq!(decode(code, block, pixel), colors[y * 5 + x]);
                }
            }
        }
    }

    #[test]
    fn explicit_and_interpolated_alpha_modes() {
        let mut values = std::array::from_fn(|i| (i * 17) as u8);
        let colors = values.map(|a| [128, 192, 240, a]);
        let block = encode_dxt(D3DFMT_DXT3, 4, 4, colors.as_flattened()).unwrap();
        assert_eq!(
            &block[..8],
            &[0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc, 0xfe]
        );
        for i in 0..16 {
            close(decode(D3DFMT_DXT3, &block, i), colors[i], [5, 3, 5, 0]);
        }
        let encoded = encode_alpha_block(&mut values);
        assert_eq!(decode_alpha_block(&encoded), values);
        for (i, value) in values.into_iter().enumerate() {
            assert!(value.abs_diff((i * 17) as u8) <= 18);
        }
        for endpoints in [(255, 0), (50, 200)] {
            let (a, b) = endpoints;
            let mut alpha = std::array::from_fn(|i| alpha_table(a, b)[i % 8]);
            let original = alpha;
            let encoded = encode_alpha_block(&mut alpha);
            assert_eq!((encoded[0], encoded[1]), endpoints);
            assert_eq!(alpha, original);
        }
        let mut constant = [93; 16];
        assert_eq!(
            decode_alpha_block(&encode_alpha_block(&mut constant)),
            [93; 16]
        );
    }

    #[test]
    fn premultiplied_dxt2_and_dxt4_recover_straight_colors() {
        let color = [200, 100, 50, 136];
        for (premul, straight) in [(D3DFMT_DXT2, D3DFMT_DXT3), (D3DFMT_DXT4, D3DFMT_DXT5)] {
            let block = encode_dxt(premul, 1, 1, &color).unwrap();
            close(decode(premul, &block, 0), color, [9, 5, 9, 0]);
            close(
                decode(straight, &block, 0),
                [107, 53, 27, 136],
                [5, 3, 5, 0],
            );
            let zero = encode_dxt(premul, 1, 1, &[199, 166, 144, 0]).unwrap();
            assert_eq!(decode(premul, &zero, 0), [0; 4]);
        }
    }

    #[test]
    fn gradient_and_input_validation() {
        let gradient: [Rgba; 16] = std::array::from_fn(|i| {
            let c = i as u8 * 17;
            [c, 255 - c, c, 255]
        });
        let block = encode_dxt(D3DFMT_DXT1, 4, 4, gradient.as_flattened()).unwrap();
        for (i, color) in gradient.into_iter().enumerate() {
            close(decode(D3DFMT_DXT1, &block, i), color, [39, 39, 39, 0]);
        }
        for (code, w, h) in [
            (0, 1, 1),
            (D3DFMT_DXT1, 0, 1),
            (D3DFMT_DXT1, 2, 1),
            (D3DFMT_DXT5, usize::MAX, 2),
        ] {
            assert_eq!(encode_dxt(code, w, h, &[0; 4]), Err(D3DERR_INVALIDCALL));
        }
    }
}
