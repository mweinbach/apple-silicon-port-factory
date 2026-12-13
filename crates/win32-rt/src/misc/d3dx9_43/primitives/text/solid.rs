//! Use the nonzero winding rule for the front face. Split at every endpoint
//! and crossing, sharing all edge vertices between neighboring horizontal
//! strips. The unpaired edges of the triangulation define the side walls,
//! including the inner walls of counters such as the hole in an O.

use super::contours::{Point, Rings};
use super::{v, Geometry, Hr, D3DERR_INVALIDCALL, DOWN, UP};
use std::collections::{BTreeSet, HashMap};

#[derive(Copy, Clone)]
struct Edge {
    low: Point,
    high: Point,
    sign: i32,
}

impl Edge {
    fn x(self, y: f64) -> f64 {
        if y <= self.low.y {
            return self.low.x;
        }
        if y >= self.high.y {
            return self.high.x;
        }
        let t = (y - self.low.y) / (self.high.y - self.low.y);
        self.low.x + t * (self.high.x - self.low.x)
    }
    fn intersection(self, other: Self) -> Option<f64> {
        let bottom = self.low.y.max(other.low.y);
        let top = self.high.y.min(other.high.y);
        if top <= bottom {
            return None;
        }
        let a = self.x(bottom) - other.x(bottom);
        let b = self.x(top) - other.x(top);
        if a * b >= 0. {
            return None;
        }
        Some(bottom + (top - bottom) * a / (a - b))
    }
}

#[derive(Default)]
struct Cap {
    points: Vec<[f32; 2]>,
    by_position: HashMap<[u32; 2], u32>,
    faces: Vec<[u32; 3]>,
    exterior: BTreeSet<(u32, u32)>,
}

impl Cap {
    fn vertex(&mut self, x: f32, y: f32) -> Hr<u32> {
        let key = [x, y].map(|f| if f == 0. { 0 } else { f.to_bits() });
        if let Some(&id) = self.by_position.get(&key) {
            return Ok(id);
        }
        let id = self.points.len() as u32;
        if id >= u16::MAX as u32 / 2 {
            return Err(D3DERR_INVALIDCALL);
        }
        self.by_position.insert(key, id);
        self.points.push([x, y]);
        Ok(id)
    }

    fn face(&mut self, a: u32, b: u32, c: u32) -> Hr<()> {
        if a == b || a == c || b == c {
            return Ok(());
        }
        for (x, y) in [(a, b), (b, c), (c, a)] {
            if !self.exterior.remove(&(y, x)) && !self.exterior.insert((x, y)) {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        if self.faces.len() >= u16::MAX as usize {
            return Err(D3DERR_INVALIDCALL);
        }
        self.faces.push([a, b, c]);
        Ok(())
    }

    fn row(&mut self, xs: &[f32], y: f64, left: Edge, right: Edge, offset: f32) -> Hr<Vec<u32>> {
        let (l, r) = (left.x(y) as f32 + offset, right.x(y) as f32 + offset);
        let mut row = vec![self.vertex(l, y as f32)?];
        for &x in xs.iter().filter(|&&x| l < x && x < r) {
            row.push(self.vertex(x, y as f32)?);
        }
        if r > l {
            row.push(self.vertex(r, y as f32)?);
        }
        Ok(row)
    }

    fn extrude(self, mesh: &mut Geometry, depth: f32) -> Hr<()> {
        let n = self.points.len() as u32;
        let base = mesh.vertices.len() as u32;
        if base + 2 * n + 4 * self.exterior.len() as u32 > u16::MAX as u32 {
            return Err(D3DERR_INVALIDCALL);
        }
        for &[x, y] in &self.points {
            mesh.vertex(v(x, y, 0.), UP);
        }
        for &[x, y] in &self.points {
            mesh.vertex(v(x, y, -depth), if depth == 0. { UP } else { DOWN });
        }
        for [a, b, c] in self.faces {
            mesh.faces.push([base + a, base + b, base + c]);
            let back = if depth == 0. { [a, b, c] } else { [a, c, b] };
            mesh.faces.push(back.map(|i| i + base + n));
        }
        for (a, b) in self.exterior {
            let [x, y] = self.points[a as usize];
            let [u, t] = self.points[b as usize];
            let (dx, dy) = (u - x, t - y);
            let len = dx.hypot(dy);
            if len == 0. {
                return Err(D3DERR_INVALIDCALL);
            }
            let normal = v(dy / len, -dx / len, 0.);
            let i = mesh.vertices.len() as u32;
            for p in [v(x, y, 0.), v(x, y, -depth), v(u, t, -depth), v(u, t, 0.)] {
                mesh.vertex(p, normal);
            }
            mesh.faces.push([i, i + 1, i + 2]);
            mesh.faces.push([i, i + 2, i + 3]);
        }
        Ok(())
    }
}

pub(super) fn add(mesh: &mut Geometry, rings: &Rings, offset: f32, depth: f32) -> Hr<()> {
    let mut levels = Vec::new();
    let mut edges = Vec::new();
    for ring in rings {
        for (&a, &b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            levels.push(a.y);
            if a.y < b.y {
                edges.push(Edge {
                    low: a,
                    high: b,
                    sign: 1,
                });
            }
            if a.y > b.y {
                edges.push(Edge {
                    low: b,
                    high: a,
                    sign: -1,
                });
            }
        }
    }
    if edges.is_empty() {
        return Ok(());
    }
    for (i, &edge) in edges.iter().enumerate() {
        for &other in &edges[..i] {
            if let Some(y) = edge.intersection(other) {
                if levels.len() >= 8192 {
                    return Err(D3DERR_INVALIDCALL);
                }
                levels.push(y);
            }
        }
    }
    levels.sort_by(f64::total_cmp);
    levels.dedup_by(|a, b| *a as f32 == *b as f32);
    let row = |y: f64| {
        let mut xs: Vec<f32> = edges
            .iter()
            .filter(|e| e.low.y <= y && y <= e.high.y)
            .map(|e| e.x(y) as f32 + offset)
            .collect();
        xs.sort_by(f32::total_cmp);
        xs.dedup();
        xs
    };
    let mut cap = Cap::default();
    let mut lower = row(levels[0]);
    let mut active = Vec::<Edge>::new();
    for band in levels.windows(2) {
        let (lo, hi) = (band[0], band[1]);
        let upper = row(hi);
        let mid = (lo + hi) * 0.5;
        active.clear();
        active.extend(
            edges
                .iter()
                .copied()
                .filter(|e| e.low.y <= mid && e.high.y > mid),
        );
        active.sort_by(|a, b| a.x(mid).total_cmp(&b.x(mid)));
        let mut winding = 0;
        let mut left = None;
        for &edge in &active {
            if winding == 0 {
                left = Some(edge);
            }
            winding += edge.sign;
            if winding == 0 {
                let start = left.take().ok_or(D3DERR_INVALIDCALL)?;
                if start.x(mid) >= edge.x(mid) {
                    continue;
                }
                let a = cap.row(&lower, lo, start, edge, offset)?;
                let b = cap.row(&upper, hi, start, edge, offset)?;
                for pair in a.windows(2) {
                    cap.face(pair[0], pair[1], b[0])?;
                }
                for pair in b.windows(2) {
                    cap.face(*a.last().unwrap(), pair[1], pair[0])?;
                }
            }
        }
        if winding != 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        lower = upper;
    }
    cap.extrude(mesh, depth)
}

#[cfg(test)]
mod tests {
    use super::super::Weld;
    use super::*;
    #[test]
    fn counters_remain_open_and_extrusion_has_closed_outward_surfaces() {
        let ring = |a: &[(i32, i32)]| {
            a.iter()
                .map(|&(x, y)| Point {
                    x: x as f64,
                    y: y as f64,
                })
                .collect()
        };
        let rings = vec![
            ring(&[(0, 0), (4, 0), (4, 4), (0, 4)]),
            ring(&[(1, 1), (1, 3), (3, 3), (3, 1)]),
        ];
        let mut mesh = Geometry::new(0, 0, Weld::Position).unwrap();
        add(&mut mesh, &rings, 0.5, 0.25).unwrap();
        let mut area = 0.;
        for face in &mesh.faces {
            let [a, b, c] = face.map(|i| mesh.vertices[i as usize].position);
            let n = mesh.vertices[face[0] as usize].normal;
            let u = v(b.x - a.x, b.y - a.y, b.z - a.z);
            let w = v(c.x - a.x, c.y - a.y, c.z - a.z);
            let cross = v(
                u.y * w.z - u.z * w.y,
                u.z * w.x - u.x * w.z,
                u.x * w.y - u.y * w.x,
            );
            assert!(n.x * cross.x + n.y * cross.y + n.z * cross.z > 0.);
            if n == UP {
                area += cross.z * 0.5;
            }
        }
        assert_eq!(area, 12.);
        assert!(!mesh.neighbors().unwrap().contains(&u32::MAX));
    }
}
