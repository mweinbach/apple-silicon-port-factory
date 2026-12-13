//! D3DX9 memory codecs for portable pixmaps, floating-point maps and
//! Radiance RGBE. The metadata parser in image.rs remains the first gate.
//! Format references are the Netpbm PPM and PFM specifications, Greg
//! Ward's "The RADIANCE Picture File Format" and Microsoft DirectXTex
//! HDR exposure and RGBE conventions. Wine's d3dx9_36/tests/surface.c
//! records native PPM success despite older D3DX documentation.

use super::image::*;
use super::surface_load::{
    raster, storage, FileImage, Hr, Layout, Pixels, Transfer, MAX_BYTES, NONE,
};
use crate::types::E_OUTOFMEMORY;

fn take<'a>(input: &mut &'a [u8], n: usize) -> Hr<&'a [u8]> {
    let (head, tail) = input.split_at_checked(n).ok_or(D3DXERR_INVALIDDATA)?;
    *input = tail;
    Ok(head)
}

fn token<'a>(input: &mut &'a [u8]) -> Hr<&'a str> {
    loop {
        *input = input.trim_ascii_start();
        if !input.starts_with(b"#") {
            break;
        }
        let end = input
            .iter()
            .position(|b| matches!(b, b'\n' | b'\r'))
            .ok_or(D3DXERR_INVALIDDATA)?;
        *input = &input[end + 1..];
    }
    let len = input
        .iter()
        .position(|b| b.is_ascii_whitespace() || *b == b'#')
        .unwrap_or(input.len());
    if len == 0 || len > 64 {
        return Err(D3DXERR_INVALIDDATA);
    }
    std::str::from_utf8(take(input, len)?).map_err(|_| D3DXERR_INVALIDDATA)
}

fn number(input: &mut &[u8]) -> Hr<u32> {
    let text = token(input)?;
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(D3DXERR_INVALIDDATA);
    }
    text.parse().map_err(|_| D3DXERR_INVALIDDATA)
}

// Skip just the header terminator. A raster may itself start with a
// whitespace byte or '#', including a little-endian float mantissa.
fn delimiter(input: &mut &[u8]) -> Hr<()> {
    if input.starts_with(b"\r\n") {
        *input = &input[2..];
    } else if !take(input, 1)?[0].is_ascii_whitespace() {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(())
}

fn put_float(pixel: &mut [u8], rgb: [f32; 3]) {
    let [r, g, b] = rgb;
    for (out, c) in pixel.chunks_exact_mut(4).zip([r, g, b, 1.]) {
        out.copy_from_slice(&c.to_le_bytes());
    }
}

fn decode_ppm(mut input: &[u8], info: D3DXIMAGE_INFO, plain: bool) -> Hr<FileImage> {
    let max = number(&mut input)?;
    if !(1..=65535).contains(&max) {
        return Err(D3DXERR_INVALIDDATA);
    }
    let n = info.Width as usize * info.Height as usize;
    if !plain {
        delimiter(&mut input)?;
    }
    let wide = max > 255;
    let sample_size = if wide && !plain { 2 } else { 1 };
    if n * 3 * sample_size > input.len() {
        return Err(D3DXERR_INVALIDDATA);
    }
    // Keep high-precision source samples through filtering, while
    // D3DXIMAGE_INFO still reports X8R8G8B8 for a portable pixmap.
    let (format, bytes) = if wide {
        (D3DFMT_A16B16G16R16, 8)
    } else {
        (D3DFMT_A8B8G8R8, 4)
    };
    let mut data = storage(n * bytes)?;
    for pixel in data.chunks_exact_mut(bytes) {
        for channel in pixel.chunks_exact_mut(bytes / 4).take(3) {
            let v = if plain {
                number(&mut input)?
            } else if wide {
                let b = take(&mut input, 2)?;
                u32::from(u16::from_be_bytes([b[0], b[1]]))
            } else {
                u32::from(take(&mut input, 1)?[0])
            };
            if v > max {
                return Err(D3DXERR_INVALIDDATA);
            }
            if wide {
                let value = ((v * 65535 + max / 2) / max) as u16;
                channel.copy_from_slice(&value.to_le_bytes());
            } else {
                channel[0] = ((v * 255 + max / 2) / max) as u8;
            }
        }
        pixel[bytes * 3 / 4..].fill(255);
    }
    raster(info, format, info.Width as usize * bytes, data)
}

fn decode_pfm(mut input: &[u8], info: D3DXIMAGE_INFO, gray: bool) -> Hr<FileImage> {
    let scale: f32 = token(&mut input)?
        .parse()
        .map_err(|_| D3DXERR_INVALIDDATA)?;
    if scale == 0. || !scale.is_finite() {
        return Err(D3DXERR_INVALIDDATA);
    }
    delimiter(&mut input)?;
    let width = info.Width as usize;
    let height = info.Height as usize;
    let bpp = if gray { 4 } else { 12 };
    let samples = take(&mut input, width * height * bpp)?;
    let mut data = storage(width * height * 16)?;
    let sample = |bytes: &[u8]| {
        let word = [bytes[0], bytes[1], bytes[2], bytes[3]];
        let value = if scale < 0. {
            f32::from_le_bytes(word)
        } else {
            f32::from_be_bytes(word)
        };
        if scale.abs() == 1. {
            value
        } else {
            value * scale.abs()
        }
    };
    // PF and Pf follow the Netpbm convention, bottom row first.
    for (row, encoded) in data
        .chunks_exact_mut(width * 16)
        .rev()
        .zip(samples.chunks_exact(width * bpp))
    {
        for (pixel, src) in row.chunks_exact_mut(16).zip(encoded.chunks_exact(bpp)) {
            let rgb = if gray {
                [sample(src); 3]
            } else {
                std::array::from_fn(|i| sample(&src[i * 4..]))
            };
            put_float(pixel, rgb);
        }
    }
    raster(info, D3DFMT_A32B32G32R32F, width * 16, data)
}

fn line<'a>(input: &mut &'a [u8]) -> Hr<&'a str> {
    let end = input
        .iter()
        .take(2048)
        .position(|&b| b == b'\n')
        .ok_or(D3DXERR_INVALIDDATA)?;
    let bytes = take(input, end + 1)?;
    std::str::from_utf8(&bytes[..end])
        .map(str::trim_end)
        .map_err(|_| D3DXERR_INVALIDDATA)
}

fn hdr_row(input: &mut &[u8], row: &mut [u8]) -> Hr<()> {
    let width = row.len() / 4;
    if (8..=32767).contains(&width) && matches!(*input, [2, 2, 0..=127, _, ..]) {
        let head = take(input, 4)?;
        if usize::from(u16::from_be_bytes([head[2], head[3]])) != width {
            return Err(D3DXERR_INVALIDDATA);
        }
        // Adaptive RGBE stores four independent channel runs per row.
        for channel in 0..4 {
            let mut written = 0;
            while written < width {
                let tag = take(input, 1)?[0] as usize;
                let repeat = tag > 128;
                let n = if repeat { tag - 128 } else { tag };
                if n == 0 || n > width - written {
                    return Err(D3DXERR_INVALIDDATA);
                }
                let bytes = take(input, if repeat { 1 } else { n })?;
                for i in 0..n {
                    row[(written + i) * 4 + channel] = bytes[if repeat { 0 } else { i }];
                }
                written += n;
            }
        }
        return Ok(());
    }

    // Uncompressed tuples and the earlier Radiance run convention.
    // Consecutive 1,1,1,count packets carry successive base-256 digits.
    let mut written = 0;
    let mut shift = 0;
    while written < width {
        let pixel = take(input, 4)?;
        if pixel[..3] == [1, 1, 1] {
            if written == 0 || shift > 8 {
                return Err(D3DXERR_INVALIDDATA);
            }
            let count = (pixel[3] as usize) << shift;
            if count > width - written {
                return Err(D3DXERR_INVALIDDATA);
            }
            for _ in 0..count {
                row.copy_within((written - 1) * 4..written * 4, written * 4);
                written += 1;
            }
            shift += 8;
        } else {
            row[written * 4..written * 4 + 4].copy_from_slice(pixel);
            written += 1;
            shift = 0;
        }
    }
    Ok(())
}

fn decode_hdr(mut input: &[u8], info: D3DXIMAGE_INFO) -> Hr<FileImage> {
    let size = input.len();
    if !matches!(line(&mut input)?, "#?RADIANCE" | "#?RGBE") {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mut rgb = false;
    let mut exposure = 1_f64;
    loop {
        let field = line(&mut input)?;
        if size - input.len() > 2048 {
            return Err(D3DXERR_INVALIDDATA);
        }
        if field.is_empty() {
            break;
        }
        if let Some(format) = field.strip_prefix("FORMAT=") {
            if format != "32-bit_rle_rgbe" {
                log::warn!("D3DXLoadSurface requires RGBE for Radiance input");
                return Err(D3DXERR_INVALIDDATA);
            }
            rgb = true;
        }
        if let Some(value) = field.strip_prefix("EXPOSURE=") {
            let factor = value
                .trim()
                .parse::<f64>()
                .map_err(|_| D3DXERR_INVALIDDATA)?;
            if !factor.is_finite() || factor <= 0. {
                return Err(D3DXERR_INVALIDDATA);
            }
            exposure *= factor;
        }
    }
    if !rgb || !exposure.is_finite() || exposure <= 0. {
        return Err(D3DXERR_INVALIDDATA);
    }
    let orientation = hdr_orientation(line(&mut input)?)?;
    if (orientation.width, orientation.height) != (info.Width, info.Height) {
        return Err(D3DXERR_INVALIDDATA);
    }
    let width = info.Width as usize;
    let height = info.Height as usize;
    let (lines, length) = if orientation.columns {
        (width, height)
    } else {
        (height, width)
    };
    if lines * 4 > input.len() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mut scan = storage(length * 4)?;
    let mut data = storage(width * height * 16)?;
    for index in 0..lines {
        hdr_row(&mut input, &mut scan)?;
        for (i, p) in scan.chunks_exact(4).enumerate() {
            let (x, y) = if orientation.columns {
                (index, i)
            } else {
                (i, index)
            };
            let x = if orientation.reverse_x {
                width - 1 - x
            } else {
                x
            };
            let y = if orientation.reverse_y {
                height - 1 - y
            } else {
                y
            };
            let at = (y * width + x) * 16;
            let mut rgb = [0.; 3];
            if p[3] != 0 {
                let scale = 2_f64.powi(i32::from(p[3]) - 136) / exposure;
                for (dst, &mantissa) in rgb.iter_mut().zip(p) {
                    *dst = ((f64::from(mantissa) + 0.5) * scale) as f32;
                    if !dst.is_finite() {
                        return Err(D3DXERR_INVALIDDATA);
                    }
                }
            }
            put_float(&mut data[at..at + 16], rgb);
        }
    }
    raster(info, D3DFMT_A32B32G32R32F, width * 16, data)
}

pub(super) fn decode(data: &[u8], info: D3DXIMAGE_INFO) -> Hr<FileImage> {
    // parse_image_info has bounded both positive dimensions. Recheck
    // each binary payload independently before publishing any samples.
    if info.ImageFileFormat == D3DXIFF_HDR {
        return decode_hdr(data, info);
    }
    let mut input = data;
    let signature = token(&mut input)?;
    if number(&mut input)? != info.Width || number(&mut input)? != info.Height {
        return Err(D3DXERR_INVALIDDATA);
    }
    match (info.ImageFileFormat, signature) {
        (D3DXIFF_PPM, "P3" | "P6") => decode_ppm(input, info, signature == "P3"),
        (D3DXIFF_PFM, "PF" | "Pf") => decode_pfm(input, info, signature == "Pf"),
        _ => Err(D3DXERR_INVALIDDATA),
    }
}

fn rgbe(color: [f32; 4]) -> Hr<[u8; 4]> {
    let [r, g, b, _] = color;
    let rgb = [r, g, b];
    if rgb.iter().any(|v| !v.is_finite()) {
        return Err(D3DERR_INVALIDCALL);
    }
    // RGBE is positive with a shared 8-bit biased exponent. Select a
    // binary scale putting the largest mantissa in the range [128,256).
    let max = r.max(g).max(b);
    if max < 1e-32 {
        return Ok([0; 4]);
    }
    let exponent = (max.to_bits() >> 23) as i32 - 126;
    if exponent > 127 {
        return Err(D3DERR_INVALIDCALL);
    }
    let scale = 2_f32.powi(8 - exponent);
    let [r, g, b] = rgb.map(|v| (v.max(0.) * scale) as u8);
    Ok([r, g, b, (exponent + 128) as u8])
}

fn encode_channel(bytes: &mut Vec<u8>, mut channel: &[u8]) {
    // Repeated groups hold up to 127 copies of one byte. Literal groups
    // hold up to 128 bytes. A run of four repays both its own tag and
    // any additional literal group split at the run.
    let repeats = |b: &[u8]| b.iter().take(127).take_while(|&&v| v == b[0]).count();
    while !channel.is_empty() {
        let n = repeats(channel);
        if n >= 4 {
            bytes.extend_from_slice(&[128 + n as u8, channel[0]]);
            channel = &channel[n..];
        } else {
            let mut end = n;
            while end < channel.len().min(128) {
                let m = repeats(&channel[end..]);
                if m >= 4 {
                    break;
                }
                end = (end + m).min(128);
            }
            bytes.push(end as u8);
            bytes.extend_from_slice(&channel[..end]);
            channel = &channel[end..];
        }
    }
}

pub(super) fn encode(file: u32, pixels: &Pixels, colors: [[u8; 4]; 256]) -> Hr<Vec<u8>> {
    let width = pixels.rect.width;
    let height = pixels.rect.height;
    let rle = (8..=32767).contains(&width);
    let (header, row) = match file {
        D3DXIFF_PPM => (format!("P6\n{width} {height}\n255\n"), width * 3),
        D3DXIFF_PFM => (format!("PF\n{width} {height}\n-1.0\n"), width * 12),
        D3DXIFF_HDR => (
            format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n"),
            if rle {
                4 + (width + width.div_ceil(128)) * 4
            } else {
                width * 4
            },
        ),
        _ => return Err(D3DERR_INVALIDCALL),
    };
    let size = row
        .checked_mul(height)
        .and_then(|n| n.checked_add(header.len()))
        .filter(|&n| n <= MAX_BYTES)
        .ok_or(E_OUTOFMEMORY)?;
    let mut output = Vec::new();
    output.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
    output.extend_from_slice(header.as_bytes());
    let transfer = Transfer::new(
        pixels,
        Layout::get(D3DFMT_A8B8G8R8)?.format,
        colors,
        NONE,
        0,
    )?;
    let mut scan = if file == D3DXIFF_HDR && rle {
        storage(width * 4)?
    } else {
        Vec::new()
    };
    for y in 0..height {
        match file {
            D3DXIFF_PPM => {
                for x in 0..width {
                    output.extend_from_slice(&transfer.point_pixel(x, y, x, y)[..3]);
                }
            }
            D3DXIFF_PFM => {
                for x in 0..width {
                    let rgb = transfer.sample(x, height - y - 1);
                    for value in &rgb[..3] {
                        output.extend_from_slice(&value.to_le_bytes());
                    }
                }
            }
            _ if !rle => {
                for x in 0..width {
                    output.extend_from_slice(&rgbe(transfer.sample(x, y))?);
                }
            }
            _ => {
                output.extend_from_slice(&[2, 2, (width >> 8) as u8, width as u8]);
                for x in 0..width {
                    for (channel, v) in rgbe(transfer.sample(x, y))?.into_iter().enumerate() {
                        scan[channel * width + x] = v;
                    }
                }
                for plane in scan.chunks_exact(width) {
                    encode_channel(&mut output, plane);
                }
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::super::surface_load::decode_file;
    use super::*;

    fn floats(image: &FileImage, i: usize) -> [f32; 4] {
        std::array::from_fn(|c| {
            let at = i * 16 + c * 4;
            f32::from_le_bytes(image.bytes[at..at + 4].try_into().unwrap())
        })
    }

    #[test]
    fn portable_pixmaps_check_precision_ranges_and_binary_prefixes() {
        let ascii = decode_file(b"P3\n# size\n2 1\n15\n0 1 15 # row\n 2 3 0").unwrap();
        assert_eq!(ascii.info.Format, D3DFMT_X8R8G8B8);
        assert_eq!(ascii.bytes, [0, 17, 255, 255, 34, 51, 0, 255]);
        let raw = decode_file(b"P6\r\n1 1\r\n255\r\n\n#\x05").unwrap();
        assert_eq!(raw.bytes, [10, 35, 5, 255]);
        let wide = decode_file(b"P6\n1 1\n65535\n\x01\x02\xef\xfe\xff\x00").unwrap();
        assert_eq!(wide.format, D3DFMT_A16B16G16R16);
        assert_eq!(wide.bytes, [2, 1, 254, 239, 0, 255, 255, 255]);
        for data in [
            &b"P3\n1 1\n1\n0 1 +1"[..],
            b"P3\n1 1\n255\n256 0 0",
            b"P6\n1 1\n65536\n123456",
            b"P6\n1 1\n0\nabc",
            b"P6\n1 1\n8\nabc",
            b"P6\n1 1\n255\nab",
        ] {
            assert!(matches!(decode_file(data), Err(D3DXERR_INVALIDDATA)));
        }
    }

    #[test]
    fn float_maps_respect_endianness_scale_and_row_order() {
        let mut pfm = b"Pf\n1 2\n2.0\n".to_vec();
        pfm.extend_from_slice(&1.25_f32.to_be_bytes());
        pfm.extend_from_slice(&(-0.5_f32).to_be_bytes());
        let image = decode_file(&pfm).unwrap();
        assert_eq!(floats(&image, 0), [-1., -1., -1., 1.]);
        assert_eq!(floats(&image, 1), [2.5, 2.5, 2.5, 1.]);
        for data in [
            &pfm[..pfm.len() - 1],
            b"PF\n1 1\nNaN\n123456789012",
            b"Pf\n1 1\n0\n1234",
        ] {
            assert!(matches!(decode_file(data), Err(D3DXERR_INVALIDDATA)));
        }
    }

    #[test]
    fn rgbe_orientation_exposure_and_legacy_repeats() {
        let mut flat = b"#?RADIANCE\nEXPOSURE=2\nFORMAT=32-bit_rle_rgbe\n\n+Y 2 -X 2\n".to_vec();
        flat.extend_from_slice(&[128, 64, 32, 136, 0, 0, 0, 0, 255, 240, 240, 137, 1, 1, 1, 1]);
        let image = decode_file(&flat).unwrap();
        assert_eq!(floats(&image, 0), [255.5, 240.5, 240.5, 1.]);
        assert_eq!(floats(&image, 1), floats(&image, 0));
        assert_eq!(floats(&image, 2), [0., 0., 0., 1.]);
        assert_eq!(floats(&image, 3), [64.25, 32.25, 16.25, 1.]);
        let mut long = b"#?RGBE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 257\n".to_vec();
        long.extend_from_slice(&[128, 64, 32, 136, 1, 1, 1, 0, 1, 1, 1, 1]);
        let image = decode_file(&long).unwrap();
        assert_eq!(floats(&image, 256), [128.5, 64.5, 32.5, 1.]);
    }

    #[test]
    fn rgbe_signed_axes_and_adaptive_columns_reconstruct_the_same_raster() {
        for (axes, red) in [
            ("-Y 2 +X 3", [1, 2, 3, 4, 5, 6]),
            ("-Y 2 -X 3", [3, 2, 1, 6, 5, 4]),
            ("+Y 2 +X 3", [4, 5, 6, 1, 2, 3]),
            ("+Y 2 -X 3", [6, 5, 4, 3, 2, 1]),
            ("+X 3 -Y 2", [1, 4, 2, 5, 3, 6]),
            ("+X 3 +Y 2", [4, 1, 5, 2, 6, 3]),
            ("-X 3 -Y 2", [3, 6, 2, 5, 1, 4]),
            ("-X 3 +Y 2", [6, 3, 5, 2, 4, 1]),
        ] {
            let mut data = format!("#?RGBE\nFORMAT=32-bit_rle_rgbe\n\n{axes}\n").into_bytes();
            for r in red {
                data.extend_from_slice(&[r, 128, 0, 136]);
            }
            let image = decode_file(&data).unwrap();
            assert_eq!((image.info.Width, image.info.Height), (3, 2));
            for i in 0..6 {
                assert_eq!(
                    floats(&image, i),
                    [1.5 + i as f32, 128.5, 0.5, 1.],
                    "{axes}"
                );
            }
        }
        let mut data = b"#?RGBE\nFORMAT=32-bit_rle_rgbe\n\n-X 2 +Y 8\n".to_vec();
        for value in [20, 10] {
            data.extend_from_slice(&[
                2, 2, 0, 8, 136, value, 8, 8, 7, 6, 5, 4, 3, 2, 1, 136, 128, 136, 136,
            ]);
        }
        let image = decode_file(&data).unwrap();
        for i in 0..16 {
            let red = if i % 2 == 0 { 10.5 } else { 20.5 };
            assert_eq!(floats(&image, i), [red, 1.5 + (i / 2) as f32, 128.5, 1.]);
        }
        data.pop();
        assert!(matches!(decode_file(&data), Err(D3DXERR_INVALIDDATA)));
    }

    #[test]
    fn adaptive_and_legacy_runs_reject_overflow_and_truncation() {
        let base = b"#?RGBE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 8\n";
        let row = [
            2, 2, 0, 8, 136, 128, 8, 1, 2, 3, 4, 5, 6, 7, 8, 136, 10, 136, 136,
        ];
        let stream = [&base[..], &row].concat();
        assert_eq!(
            floats(&decode_file(&stream).unwrap(), 7),
            [128.5, 8.5, 10.5, 1.]
        );
        for end in base.len()..stream.len() {
            assert!(matches!(
                decode_file(&stream[..end]),
                Err(D3DXERR_INVALIDDATA)
            ));
        }
        for bad in [
            &[2, 2, 0, 9, 136, 0][..],
            &[2, 2, 0, 8, 0],
            &[2, 2, 0, 8, 137, 0],
            &[1, 1, 1, 8],
            &[32, 32, 128, 136, 1, 1, 1, 8],
            &[32, 32, 128, 136, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0],
        ] {
            assert!(matches!(
                decode_file(&[&base[..], bad].concat()),
                Err(D3DXERR_INVALIDDATA)
            ));
        }
        let xyz = b"#?RGBE\nFORMAT=32-bit_rle_xyze\n\n-Y 1 +X 1\n1234";
        assert!(matches!(decode_file(xyz), Err(D3DXERR_INVALIDDATA)));
        assert_eq!(rgbe([1., 0.5, 0.25, 0.]), Ok([128, 64, 32, 129]));
        assert_eq!(rgbe([f32::MAX; 4]), Err(D3DERR_INVALIDCALL));
        assert_eq!(rgbe([f32::NAN; 4]), Err(D3DERR_INVALIDCALL));
    }
}
