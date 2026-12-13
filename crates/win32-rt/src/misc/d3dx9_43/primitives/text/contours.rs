//! Flatten the fixed-point TTPOLYGONHEADER and TTPOLYCURVE records returned
//! by GGO_NATIVE. Coordinates are normalized to em units before subdivision.

use super::{Hr, D3DERR_INVALIDCALL};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    fn midpoint(self, b: Self) -> Self {
        Self {
            x: (self.x + b.x) * 0.5,
            y: (self.y + b.y) * 0.5,
        }
    }

    fn squared_distance(self, a: Self, b: Self) -> f64 {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let length = dx * dx + dy * dy;
        let t = if length == 0. {
            0.
        } else {
            (((self.x - a.x) * dx + (self.y - a.y) * dy) / length).clamp(0., 1.)
        };
        (self.x - a.x - t * dx).powi(2) + (self.y - a.y - t * dy).powi(2)
    }
}

pub(super) type Rings = Vec<Vec<Point>>;
const LIMIT: usize = 4096;

fn add(ring: &mut Vec<Point>, pt: Point) -> Hr<()> {
    if ring.len() >= LIMIT {
        return Err(D3DERR_INVALIDCALL);
    }
    if ring.last() != Some(&pt) {
        ring.push(pt);
    }
    Ok(())
}

fn curve(ring: &mut Vec<Point>, controls: &[Point], eps: f64, depth: u8) -> Hr<()> {
    let start = controls[0];
    let end = *controls.last().unwrap();
    if controls[1..controls.len() - 1]
        .iter()
        .all(|&p| p.squared_distance(start, end) <= eps)
    {
        return add(ring, end);
    }
    if depth >= 20 {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut left = [start; 4];
    let mut right = [end; 4];
    let n = controls.len();
    let mut work = [start; 4];
    work[..n].copy_from_slice(controls);
    for i in 1..n {
        for j in 0..n - i {
            work[j] = work[j].midpoint(work[j + 1]);
        }
        left[i] = work[0];
        right[n - i - 1] = work[n - i - 1];
    }
    curve(ring, &left[..n], eps, depth + 1)?;
    curve(ring, &right[..n], eps, depth + 1)
}

fn point(data: &[u8], scale: f64) -> Point {
    let coord = |off| i32::from_le_bytes(data[off..off + 4].try_into().unwrap()) as f64 * scale;
    Point {
        x: coord(0),
        y: coord(4),
    }
}

pub(super) fn read(mut bytes: &[u8], em: f64, deviation: f64) -> Hr<Rings> {
    let mut rings = Vec::new();
    let scale = 1. / (65536. * em);
    let eps = deviation.powi(2);
    let mut count = 0;
    while !bytes.is_empty() {
        let header = bytes.get(..16).ok_or(D3DERR_INVALIDCALL)?;
        let cb = u32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
        if header[4..8] != 24u32.to_le_bytes() {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut data = bytes.get(16..cb).ok_or(D3DERR_INVALIDCALL)?;
        bytes = &bytes[cb..];
        let mut ring = vec![point(&header[8..], scale)];
        while !data.is_empty() {
            let head = data.get(..4).ok_or(D3DERR_INVALIDCALL)?;
            let kind = u16::from_le_bytes([head[0], head[1]]);
            let n = u16::from_le_bytes([head[2], head[3]]) as usize;
            let raw = data.get(4..4 + 8 * n).ok_or(D3DERR_INVALIDCALL)?;
            let p = |i: usize| point(&raw[i * 8..], scale);
            match kind {
                1 if n >= 1 => {
                    for i in 0..n {
                        add(&mut ring, p(i))?;
                    }
                }
                2 if n >= 2 => {
                    for i in 0..n - 1 {
                        let start = *ring.last().unwrap();
                        let end = if i + 2 == n {
                            p(i + 1)
                        } else {
                            p(i).midpoint(p(i + 1))
                        };
                        curve(&mut ring, &[start, p(i), end], eps, 0)?;
                    }
                }
                3 if n > 0 && n % 3 == 0 => {
                    for i in (0..n).step_by(3) {
                        let start = *ring.last().unwrap();
                        curve(&mut ring, &[start, p(i), p(i + 1), p(i + 2)], eps, 0)?;
                    }
                }
                _ => return Err(D3DERR_INVALIDCALL),
            }
            data = &data[4 + 8 * n..];
        }
        if ring.first() == ring.last() {
            ring.pop();
        }
        if ring.len() >= 3 {
            count += ring.len();
            if count > LIMIT {
                return Err(D3DERR_INVALIDCALL);
            }
            rings.push(ring);
        }
    }
    Ok(rings)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quadratic_and_cubic_flatten_to_bounded_segments() {
        let mut bytes = Vec::new();
        for word in [
            64i32, 24, 0, 0, 0x20002, 65536, 65536, 131072, 0, 0x30003, 131072, -65536, 0, -65536,
            0, 0,
        ] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let coarse = read(&bytes, 1., 0.5).unwrap();
        let fine = read(&bytes, 1., 0.01).unwrap();
        assert_eq!(fine.len(), 1);
        assert!(fine[0].len() > coarse[0].len());
        assert!(fine[0].contains(&Point { x: 1., y: 0.5 }));
        assert!(fine[0].contains(&Point { x: 1., y: -0.75 }));
        assert!(read(&bytes[..63], 1., 0.1).is_err());
        bytes[16] = 4;
        assert!(read(&bytes, 1., 0.1).is_err());
    }
}
