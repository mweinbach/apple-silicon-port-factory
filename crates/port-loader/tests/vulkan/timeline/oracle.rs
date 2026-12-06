//! Integer reference for the chosen inputs. Nothing here reads a GPU result
//! to generate the next expected image. Keep every component comparison exact.
use anyhow::{ensure, Context, Result};

type Pixel = [u8; 4];

fn initial(x: usize, y: usize) -> Pixel {
    // A five-cell glider repeats every four or eight cells on each axis.
    let tile = |i: usize| i % if i / 16 % 2 == 0 { 4 } else { 8 };
    match (tile(x), tile(y)) {
        (1, 0) | (2, 1) | (0..=2, 2) => [255, 255, 255, 0],
        _ => [0; 4],
    }
}

fn nearest(n: usize, d: usize) -> u8 {
    // The non-square power-of-two grids and chosen alphas avoid halves.
    // Don't let a new fixture silently depend on a driver's tie breaking.
    assert_ne!(2 * (n % d), d);
    ((n + d / 2) / d).min(255) as u8
}

fn update(x: usize, y: usize, w: usize, h: usize) -> Pixel {
    let mut neighbors = 0;
    for dy in [h - 1, 0, 1] {
        for dx in [w - 1, 0, 1] {
            if (dx, dy) != (0, 0) && initial((x + dx) % w, (y + dy) % h)[0] != 0 {
                neighbors += 1;
            }
        }
    }
    match (initial(x, y)[0] != 0, neighbors) {
        // All inputs are white or black. For a survivor, adding itself to
        // its white neighbors before dividing by their count saturates RGB.
        (true, 2 | 3) => [255, 255, 255, 0],
        (false, 3) => {
            let (u, v, d) = ((2 * x + 1) * h, (2 * y + 1) * w, 2 * w * h);
            [
                nearest(255 * u, d),
                nearest(255 * v, d),
                nearest(255 * d.saturating_sub(u + v), d),
                0,
            ]
        }
        _ => [0; 4],
    }
}

fn mutate(mut p: Pixel, counter: u8) -> Pixel {
    p[3] = if p[..3] == [0; 3] {
        0
    } else {
        p[3].max(counter)
    };
    p
}

fn shade(p: Pixel, bgra: bool) -> Pixel {
    let [r, g, b, a] = p.map(usize::from);
    let gray = 3 * r + 6 * g + b;
    let mix = |c| nearest(gray * (255 - a) + 10 * c * a, 2550);
    if bgra {
        [mix(b), mix(g), mix(r), 255]
    } else {
        [mix(r), mix(g), mix(b), 255]
    }
}

fn plane(
    bytes: &mut &[u8],
    label: &str,
    w: usize,
    h: usize,
    expected: impl Fn(usize, usize) -> Pixel,
) -> Result<()> {
    ensure!(bytes.len() >= w * h * 4, "truncated {label}");
    let (image, rest) = bytes.split_at(w * h * 4);
    for (i, actual) in image.chunks_exact(4).enumerate() {
        let (x, y) = (i % w, i / w);
        let want = expected(x, y);
        ensure!(
            actual == want,
            "{label} ({x},{y}) got {actual:?}, expected {want:?}"
        );
    }
    *bytes = rest;
    Ok(())
}

/// The Win64 guest writes a seven-word little-endian header, then tightly
/// packed RGBA8 compute images and the raw RGBA8 or BGRA8 swapchain image.
pub(super) fn check(mut bytes: &[u8], log: &str) -> Result<()> {
    let mut presents = log
        .lines()
        .map(str::trim)
        .filter(|s| s.starts_with("LIFE_PRESENT "));
    let mut value = 0xffff_fffeu64;
    let mut pixels = 0;
    let mut texels = 0;
    for (w, h, sw, sh) in [(32, 16, 256, 192), (64, 32, 384, 256)] {
        let board: Vec<_> = (0..w * h).map(|i| update(i % w, i / w, w, h)).collect();
        for lang in 0..2 {
            let mut current = board.clone();
            for (f, counter) in [51, 85, 0, 153].into_iter().enumerate() {
                ensure!(bytes.len() >= 28, "missing header for {lang} frame {f}");
                let [l, t, bw, bh, x, y, format] = std::array::from_fn(|i| {
                    u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()) as usize
                });
                bytes = &bytes[28..];
                ensure!(
                    [l, t, bw, bh, x, y] == [lang, f, w, h, sw, sh] && matches!(format, 37 | 44),
                    "unexpected readback header {l} {t} {bw} {bh} {x} {y} {format}"
                );
                value += 2;
                let marker = format!("LIFE_PRESENT lang={lang} frame={f} board={w}x{h} swap={sw}x{sh} timeline={value}");
                ensure!(
                    presents.next() == Some(marker.as_str()),
                    "expected {marker}"
                );
                if f == 0 {
                    plane(&mut bytes, "initial", w, h, initial).context(marker.clone())?;
                    plane(&mut bytes, "update", w, h, |x, y| board[y * w + x])
                        .context(marker.clone())?;
                    texels += 2 * w * h;
                }
                for p in &mut current {
                    *p = mutate(*p, counter);
                }
                plane(&mut bytes, "mutate", w, h, |x, y| current[y * w + x])
                    .context(marker.clone())?;
                // Positive viewport, driver vertex Y conversion, nearest
                // sampler, integral magnification. Pixel centers are inside
                // their source texel, including at the far edges.
                plane(&mut bytes, "swapchain", sw, sh, |x, y| {
                    shade(current[(y * h / sh) * w + x * w / sw], format == 44)
                })
                .context(marker)?;
                texels += w * h;
                pixels += sw * sh;
            }
        }
    }
    ensure!(presents.next().is_none(), "extra presentation");
    ensure!(bytes.is_empty(), "{} extra readback bytes", bytes.len());
    eprintln!("checked {texels} compute texels and {pixels} pre-present pixels over 16 frames, timeline through {value}");
    Ok(())
}

#[test]
fn wraps_the_board_and_preserves_alpha_on_a_lower_counter() {
    assert_eq!(update(1, 0, 32, 16), [0; 4]);
    assert_eq!(update(2, 1, 32, 16), [255, 255, 255, 0]);
    // A birth at the bottom edge needs a neighbor from the top row.
    let birth = update(2, 15, 32, 16);
    assert_eq!(birth, [20, 247, 0, 0]);
    let colored = mutate(mutate(birth, 85), 0);
    assert_eq!(colored, [20, 247, 0, 85]);
    assert_eq!(shade(colored, false), [109, 185, 103, 255]);
    assert_eq!(shade(colored, true), [103, 185, 109, 255]);
}

#[test]
fn exact_reference_detects_a_single_component_and_short_reads() {
    let good = [[1u8, 2, 3, 4], [5, 6, 7, 8]];
    for (i, valid) in [(None, true), (Some(7), false)] {
        let mut raw = good.concat();
        if let Some(i) = i {
            raw[i] ^= 1;
        }
        let mut input = raw.as_slice();
        assert_eq!(
            plane(&mut input, "control", 2, 1, |x, _| good[x]).is_ok(),
            valid
        );
        if valid {
            assert!(input.is_empty());
        }
        assert!(plane(&mut &raw[..7], "short", 2, 1, |x, _| good[x]).is_err());
    }
}
