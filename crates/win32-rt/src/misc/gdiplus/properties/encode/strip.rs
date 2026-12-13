//! TIFF 6.0 sections 9 and 13. PackBits packets stop at row boundaries.
//! TIFF LZW codes are packed high-bit first and widen one code earlier
//! than the low-bit-first codes used by the GIF encoder.

use super::*;

pub(super) fn compress(data: Vec<u8>, stride: usize, compression: u16) -> ResultOf<Vec<u8>> {
    if data.is_empty() || stride == 0 || data.len() % stride != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    match compression {
        1 => Ok(data),
        5 => lzw(&data),
        32773 => {
            let mut out = Vec::new();
            for row in data.chunks_exact(stride) {
                packbits(&mut out, row)?;
            }
            Ok(out)
        }
        _ => Err(STATUS_INVALID_PARAMETER),
    }
}

fn packbits(out: &mut Vec<u8>, mut row: &[u8]) -> ResultOf<()> {
    while let Some(&byte) = row.first() {
        let run = row.iter().take(128).take_while(|&&b| b == byte).count();
        if run >= 3 {
            push(out, &[(257 - run) as u8, byte])?;
            row = &row[run..];
            continue;
        }
        // A pair fits in a literal packet. Stop just before a longer run,
        // including when the next packet crosses a 128-byte boundary.
        let mut len = run;
        while len < row.len().min(128) {
            if len + 2 < row.len() && row[len] == row[len + 1] && row[len] == row[len + 2] {
                break;
            }
            len += 1;
        }
        push(out, &[(len - 1) as u8])?;
        push(out, &row[..len])?;
        row = &row[len..];
    }
    Ok(())
}

#[derive(Default)]
struct Codes {
    bytes: Vec<u8>,
    bits: u32,
    used: u8,
}

impl Codes {
    fn emit(&mut self, value: u16, width: u8) -> ResultOf<()> {
        self.bits = (self.bits << width) | u32::from(value);
        self.used += width;
        while self.used >= 8 {
            self.used -= 8;
            push(&mut self.bytes, &[(self.bits >> self.used) as u8])?;
        }
        Ok(())
    }
}

fn lzw(data: &[u8]) -> ResultOf<Vec<u8>> {
    const CLEAR: u16 = 256;
    const END: u16 = 257;
    let (&first, rest) = data.split_first().ok_or(STATUS_INVALID_PARAMETER)?;
    let mut dict = std::collections::HashMap::<(u16, u8), u16>::new();
    dict.try_reserve(data.len().min(4096))
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    let mut codes = Codes::default();
    let mut width = 9;
    let mut next = END + 1;
    codes.emit(CLEAR, width)?;
    let mut prefix = u16::from(first);
    for &suffix in rest {
        if let Some(&code) = dict.get(&(prefix, suffix)) {
            prefix = code;
            continue;
        }
        codes.emit(prefix, width)?;
        dict.insert((prefix, suffix), next);
        next += 1;
        if next == 4094 {
            codes.emit(CLEAR, width)?;
            dict.clear();
            width = 9;
            next = END + 1;
        } else if next == 1 << width {
            width += 1;
        }
        prefix = u16::from(suffix);
    }
    codes.emit(prefix, width)?;
    // The decoder can move to a wider code just before reading EOI.
    if next + 1 == 1 << width {
        width += 1;
    }
    codes.emit(END, width)?;
    if codes.used != 0 {
        push(&mut codes.bytes, &[(codes.bits << (8 - codes.used)) as u8])?;
    }
    Ok(codes.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiff_strip_packets_stop_at_row_boundaries() {
        assert_eq!(compress(vec![1; 6], 3, 32773).unwrap(), [254, 1, 254, 1]);
        assert_eq!(
            compress(vec![9; 130], 130, 32773).unwrap(),
            [129, 9, 1, 9, 9]
        );
        assert_eq!(
            compress(vec![1, 2, 3], 2, 32773),
            Err(STATUS_INVALID_PARAMETER)
        );
        assert_eq!(compress(vec![0], 1, 4), Err(STATUS_INVALID_PARAMETER));
        assert_eq!(compress(vec![42], 1, 5).unwrap(), [0x80, 0x0a, 0xa0, 0x20]);
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn tiff_strips_reopen_at_code_width_changes_and_dictionary_resets() {
        let colors = vec![0xff12_3456; 256]; // Equal colors must retain distinct indices.
        for (width, height) in [(253, 1), (254, 1), (255, 1), (997, 25)] {
            let mut state = 7u32;
            let pixels = (0..width * height)
                .map(|i| {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    if i < 256 {
                        i as u8
                    } else if i % 1000 < 131 {
                        9
                    } else {
                        (state >> 24) as u8
                    }
                })
                .collect::<Vec<_>>();
            for compression in [5, 32773] {
                let bytes = indexed_tiff(
                    [width, height],
                    8,
                    pixels.clone(),
                    &colors,
                    [96.0, 96.0],
                    &Properties::default(),
                    compression,
                )
                .unwrap();
                check_tiff_compression(&bytes, 1, compression).unwrap();
                let frame = apple_imageio::decode_frame(&bytes, 0).unwrap();
                assert_eq!(frame.indices.as_deref(), Some(pixels.as_slice()));
                assert!(frame
                    .pixels
                    .chunks_exact(4)
                    .all(|p| p == [0x56, 0x34, 0x12, 255]));
            }
        }
    }
}
