//! Interior fills for BT_BORDERFILL. The Microsoft visual style property
//! definitions specify a total weight of 255 across GRADIENTRATIO1..5.

use super::*;

pub(super) enum Fill<'a> {
    Solid(i32),
    Gradient {
        kind: i32,
        stops: Vec<(f64, [u8; 4])>,
        direct: Option<[i32; 2]>,
    },
    Tile(Image<'a>, bool),
}

fn bgra(color: i32) -> [u8; 4] {
    let [r, g, b, _] = color.to_le_bytes();
    [b, g, r, 255]
}

// For explicit weights, partition the span in the requested proportions.
// Blend equal lengths on either side of each boundary. Each adjacent pair
// then contributes exactly the specified amount without overlapping its
// neighboring transitions.
fn weighted(colors: &[i32], weights: &[i32]) -> Result<Vec<(f64, [u8; 4])>, HRESULT> {
    if weights.iter().any(|w| !(0..=255).contains(w)) || weights.iter().sum::<i32>() != 255 {
        return Err(BAD_FORMAT);
    }
    let active: Vec<_> = weights
        .iter()
        .zip(colors)
        .filter_map(|(&weight, &color)| {
            (weight > 0).then_some((f64::from(weight) / 255.0, bgra(color)))
        })
        .collect();
    let Some(first) = active.first() else {
        return Err(BAD_FORMAT);
    };
    let mut stops = vec![(0.0, first.1)];
    let mut edge = 0.0;
    for (i, pair) in active.windows(2).enumerate() {
        edge += pair[0].0;
        let a = pair[0].0 / if i == 0 { 1.0 } else { 2.0 };
        let b = pair[1].0 / if i + 2 == active.len() { 1.0 } else { 2.0 };
        let radius = a.min(b);
        stops.push((edge - radius, pair[0].1));
        stops.push((edge + radius, pair[1].1));
    }
    Ok(stops)
}

fn sample(stops: &[(f64, [u8; 4])], position: f64) -> [u8; 4] {
    let mut previous = stops[0];
    for &(end, color) in &stops[1..] {
        if position < end && previous.0 < end {
            let fraction = ((position - previous.0) / (end - previous.0)).max(0.0);
            return std::array::from_fn(|i| {
                let value = f64::from(previous.1[i]);
                (value + (f64::from(color[i]) - value) * fraction) as u8
            });
        }
        previous = (end, color);
    }
    previous.1
}

impl<'a> Fill<'a> {
    pub(super) fn new(part: Part<'a>, rect: RECT, flags: u32) -> Result<Self, HRESULT> {
        let kind = part.value(4003, 0)?;
        match kind {
            0 => Ok(Self::Solid(part.value(3802, 0xffffff)?)),
            1..=3 => {
                let mut colors = vec![part.value(3810, 0)?, part.value(3811, 0xffffff)?];
                for id in 3812..=3814 {
                    if part.class.lookup(part.id, part.state, id).is_some() {
                        if colors.len() != (id - 3810) as usize {
                            return Err(BAD_FORMAT);
                        }
                        colors.push(part.value(id, 0)?);
                    }
                }
                let weighted_stops =
                    (2406..=2410).any(|id| part.class.lookup(part.id, part.state, id).is_some());
                let direct = if kind != 3
                    && !weighted_stops
                    && colors.len() == 2
                    && part.value(4002, 0)? == 0
                {
                    Some([colors[0], colors[1]])
                } else {
                    None
                };
                let stops = if weighted_stops {
                    let mut weights = [0; 5];
                    for (i, weight) in weights.iter_mut().enumerate() {
                        *weight = part.value(2406 + i as i32, 0)?;
                        if i >= colors.len() && *weight != 0 {
                            return Err(BAD_FORMAT);
                        }
                    }
                    weighted(&colors, &weights[..colors.len()])?
                } else {
                    colors
                        .iter()
                        .enumerate()
                        .map(|(i, color)| (i as f64 / (colors.len() - 1) as f64, bgra(*color)))
                        .collect()
                };
                Ok(Self::Gradient {
                    kind,
                    stops,
                    direct,
                })
            }
            4 => {
                let mirror = flags & (DTBG_MIRRORDC | DTBG_NOMIRROR) == DTBG_MIRRORDC
                    && part.value(2209, 0)? != 0;
                Ok(Self::Tile(Image::load(part, Some(rect), false)?, mirror))
            }
            _ => Err(E_PROP_ID_UNSUPPORTED),
        }
    }

    pub(super) unsafe fn paint(
        &self,
        dc: usize,
        rect: RECT,
        shape: &Object,
        flags: u32,
    ) -> Result<(), HRESULT> {
        match self {
            Self::Solid(color) => return fill_region(dc, shape, *color),
            Self::Gradient {
                kind,
                direct: Some([first, last]),
                ..
            } => return gradient(dc, rect, *first, *last, *kind == 1),
            _ => (),
        }
        let clip = gdi::snapshot_region(shape.0).ok_or(E_FAIL)?;
        let [w, h] = rect_size(rect)?;
        image::overlay(dc, rect, |x, y| {
            if !clip.pt_in_region(rect.left + x, rect.top + y) {
                return Ok([0; 4]);
            }
            match self {
                Self::Gradient { kind, stops, .. } => {
                    let fraction = match kind {
                        1 => f64::from(y) / f64::from(h),
                        2 => f64::from(x) / f64::from(w),
                        _ => {
                            let distance = |v: i32, size: i32| {
                                (2.0 * f64::from(v) - f64::from(size - 1))
                                    / f64::from((size - 1).max(1))
                            };
                            distance(x, w).hypot(distance(y, h)).min(1.0)
                        }
                    };
                    Ok(sample(stops, fraction))
                }
                Self::Tile(image, mirror) => {
                    image.tile(if *mirror { w - x - 1 } else { x }, y, flags)
                }
                Self::Solid(color) => Ok(bgra(*color)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weighted_gradients_preserve_stops_and_validate_all_ratios() {
        let colors = [0, 0xff, 0xffffff];
        assert!(weighted(&colors, &[0, -1, 256]).is_err());
        assert!(weighted(&colors, &[1, 2, 3]).is_err());
        let red = weighted(&colors, &[0, 255, 0]).unwrap();
        assert_eq!(sample(&red, 0.9), [0, 0, 255, 255]);
        let stops = weighted(&colors, &[85, 85, 85]).unwrap();
        assert_eq!(sample(&stops, 0.0), [0, 0, 0, 255]);
        assert_eq!(sample(&stops, 0.5), [0, 0, 255, 255]);
        assert_eq!(sample(&stops, 1.0), [255; 4]);
    }
}
