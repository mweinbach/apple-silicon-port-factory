//! BI_RLE4 and BI_RLE8 DIB runs. Based on the bitmap compression format
//! and Wine 12.0-rc2 dlls/win32u/dib.c, build_rle_bitmap.
//! Copyright 1993, 1994 Alexandre Julliard and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The encoded stream is bounded by biSizeImage. Reject truncated commands,
//! invalid palette references, and runs that exceed the destination.

fn pixel_count(width: usize, height: usize) -> Option<usize> {
    // Matches the GDI transfer limit of 256 MiB at 32 bpp.
    width
        .checked_mul(height)
        .filter(|n| (1..=1 << 26).contains(n))
}

/// Visit explicitly written indices in DIB order, starting at the bottom.
/// Delta skips, row tails and early termination leave the destination
/// untouched. Write to private staging memory only: failure can occur after
/// earlier runs have been decoded. On success return the painted pixel count.
pub(crate) fn decode_runs(
    mut data: &[u8],
    width: usize,
    height: usize,
    depth: usize,
    palette_len: usize,
    mut write: impl FnMut(usize, usize, u8),
) -> Option<usize> {
    pixel_count(width, height)?;
    if !matches!(depth, 4 | 8) || !(1..=1 << depth).contains(&palette_len) {
        return None;
    }
    let (mut x, mut y, mut painted) = (0usize, 0usize, 0usize);
    loop {
        let [count, value] = *data.first_chunk::<2>()?;
        data = &data[2..];
        match (count, value) {
            (0, 1) => return Some(painted),
            _ if y >= height => return None,
            (0, 0) => {
                x = 0;
                y += 1;
                // GDI stops at the last complete scan line even when
                // a separate end-of-bitmap escape is absent.
                if y == height && data.is_empty() {
                    return Some(painted);
                }
            }
            (0, 2) => {
                let [dx, dy] = *data.first_chunk::<2>()?;
                data = &data[2..];
                x += dx as usize;
                y += dy as usize;
                if x > width || y >= height {
                    return None;
                }
            }
            _ => {
                let n = if count == 0 { value } else { count } as usize;
                if x + n > width {
                    return None;
                }
                let literal = if count == 0 {
                    // Absolute runs occupy a whole number of WORDs.
                    let bytes = (n * depth).div_ceil(16) * 2;
                    let (run, tail) = data.split_at_checked(bytes)?;
                    data = tail;
                    run
                } else {
                    &[]
                };
                for i in 0..n {
                    // The first 4-bit index always uses the high nibble,
                    // including runs starting at odd destination x.
                    let byte = if count == 0 {
                        literal[i * depth / 8]
                    } else {
                        value
                    };
                    let index = match (depth, i & 1) {
                        (4, 0) => byte >> 4,
                        (4, _) => byte & 15,
                        _ => byte,
                    };
                    if index as usize >= palette_len {
                        return None;
                    }
                    write(x + i, y, index);
                }
                x += n;
                painted += n;
            }
        }
    }
}

/// Unpack a new DIB to one byte per index, bottom row first. Holes retain
/// the zero initialization of a new DIB section. Use decode_runs when the
/// previous destination contents must instead survive those holes.
pub(crate) fn decode_indices(
    data: &[u8],
    width: usize,
    height: usize,
    depth: usize,
    palette_len: usize,
) -> Option<Vec<u8>> {
    let count = pixel_count(width, height)?;
    if data.len() < 2 {
        return None;
    }
    let mut indices = Vec::new();
    indices.try_reserve_exact(count).ok()?;
    indices.resize(count, 0);
    decode_runs(data, width, height, depth, palette_len, |x, y, index| {
        indices[y * width + x] = index;
    })?;
    Some(indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rle4_run_parity_alternates_from_high_nibble_and_consumes_word_padding() {
        let bytes = [
            1, 0x10, 3, 0x23, 0, 3, 0x45, 0x60, 0, 0, 0, 5, 0x76, 0x54, 0x30, 0xcc, 2, 0x21, 0, 0,
            0, 1,
        ];
        assert_eq!(
            decode_indices(&bytes, 7, 2, 4, 8).unwrap(),
            [1, 2, 3, 2, 4, 5, 6, 7, 6, 5, 4, 3, 2, 1]
        );
    }

    #[test]
    fn rle8_sparse_delta_and_early_end_preserve_unpainted_destination() {
        let bytes = [0, 3, 1, 2, 3, 0, 0, 2, 1, 1, 1, 4, 0, 1];
        let mut out = [0xa5; 15];
        assert_eq!(
            decode_runs(&bytes, 5, 3, 8, 5, |x, y, index| out[5 * y + x] = index),
            Some(4)
        );
        assert_eq!(&out[..3], &[1, 2, 3]);
        assert_eq!(out[9], 4);
        assert_eq!(out.iter().filter(|&&v| v == 0xa5).count(), 11);
        assert_eq!(
            decode_indices(&bytes, 5, 3, 8, 5).unwrap(),
            [1, 2, 3, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0]
        );
        assert_eq!(decode_indices(&[2, 1, 0, 0], 2, 1, 8, 2).unwrap(), [1, 1]);
    }

    #[test]
    fn malformed_runs_fail_before_out_of_range_writes() {
        for bytes in [
            &[][..],
            &[0],
            &[2, 1],
            &[3, 2, 0, 1],
            &[2, 4, 0, 1],
            &[0, 2, 4, 0, 0, 1],
            &[0, 2, 0, 1, 0, 1],
            &[0, 2, 0],
            &[0, 0, 1, 0, 0, 1],
            &[0, 3, 1, 2, 3, 0, 1],
        ] {
            assert!(decode_runs(bytes, 2, 1, 8, 4, |x, y, i| assert!(
                x < 2 && y == 0 && i < 4
            ))
            .is_none());
        }
        assert!(decode_indices(&[0, 3, 1, 2, 3], 3, 1, 8, 4).is_none());
        assert!(decode_indices(&[0, 5, 0x12, 0x32, 0x10], 5, 1, 4, 4).is_none());
        assert!(decode_indices(&[2, 0x1f, 0, 1], 2, 1, 4, 4).is_none());
        assert!(decode_indices(&[0, 1], usize::MAX, 2, 4, 16).is_none());
        assert!(decode_indices(&[0, 1], 1, 1, 16, 16).is_none());
    }
}
