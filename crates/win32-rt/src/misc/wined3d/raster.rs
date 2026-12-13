//! Single-sample fixed-function rasterization. Homogeneous clipping precedes
//! perspective division. Top-left triangle coverage uses D3D9 integer pixel
//! centers and eight subpixel bits.
use super::*;
fn plane(v: VertexOutput, i: usize) -> f32 {
    let [x, y, z, w] = v.clip;
    match i {
        0 => w + x,
        1 => w - x,
        2 => w + y,
        3 => w - y,
        4 => z,
        _ => w - z,
    }
}
fn lerp(a: VertexOutput, b: VertexOutput, t: f32) -> VertexOutput {
    VertexOutput {
        clip: mix(a.clip, b.clip, t),
        diffuse: mix(a.diffuse, b.diffuse, t),
        specular: mix(a.specular, b.specular, t),
    }
}
#[derive(Clone, Copy)]
struct Screen {
    pos: Color,
    diffuse: Color,
    specular: Color,
}
impl Screen {
    fn new(v: VertexOutput, vp: [f32; 6]) -> Option<Self> {
        if v.clip[3] <= 0. {
            return None;
        }
        let pos = viewport_transform(v.clip, vp);
        if !pos.iter().all(|v| v.is_finite()) {
            return None;
        }
        Some(Self {
            pos,
            diffuse: v.diffuse,
            specular: v.specular,
        })
    }
    fn xy(self) -> [i64; 2] {
        [self.pos[0], self.pos[1]].map(|n| (n * 256.).round_ties_even() as i64)
    }
}
fn edge(a: [i64; 2], b: [i64; 2], p: [i64; 2]) -> i64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}
fn top_left(a: [i64; 2], b: [i64; 2]) -> bool {
    a[1] > b[1] || (a[1] == b[1] && a[0] < b[0])
}
impl Fragments {
    fn planes(&self) -> usize {
        if self.raster[6] != 0 {
            6
        } else {
            4
        }
    }
    pub fn point(&mut self, v: VertexOutput) {
        self.stats.primitives += 1;
        self.stats.clip_input += 1;
        if (0..self.planes()).any(|i| plane(v, i) < 0.) {
            return;
        }
        if let Some(p) = Screen::new(v, self.vp) {
            self.stats.clip_output += 1;
            self.dot(p, true);
        }
    }
    fn dot(&mut self, p: Screen, front: bool) {
        self.pixel(
            p.pos[0].round() as i32,
            p.pos[1].round() as i32,
            p.pos[2],
            front,
            p.diffuse,
            p.specular,
        );
    }
    pub fn line(&mut self, mut a: VertexOutput, mut b: VertexOutput) {
        self.stats.primitives += 1;
        self.stats.clip_input += 1;
        if self.flat {
            b.diffuse = a.diffuse;
            b.specular = a.specular;
        }
        for i in 0..self.planes() {
            let (fa, fb) = (plane(a, i), plane(b, i));
            if fa < 0. && fb < 0. {
                return;
            }
            if (fa < 0.) != (fb < 0.) {
                let cut = lerp(a, b, fa / (fa - fb));
                if fa < 0. {
                    a = cut;
                } else {
                    b = cut;
                }
            }
        }
        let (Some(a), Some(b)) = (Screen::new(a, self.vp), Screen::new(b, self.vp)) else {
            return;
        };
        self.stats.clip_output += 1;
        self.segment(a, b, true);
    }
    fn segment(&mut self, a: Screen, b: Screen, front: bool) {
        let delta = [b.pos[0] - a.pos[0], b.pos[1] - a.pos[1]];
        let count = delta[0].abs().max(delta[1].abs()).ceil() as u32;
        for i in 0..count {
            let t = i as f32 / count as f32;
            let pos = mix(a.pos, b.pos, t);
            let blend = t * b.pos[3] / pos[3];
            self.pixel(
                pos[0].round() as i32,
                pos[1].round() as i32,
                pos[2],
                front,
                mix(a.diffuse, b.diffuse, blend),
                mix(a.specular, b.specular, blend),
            );
        }
    }
    pub fn triangle(&mut self, mut v: [VertexOutput; 3]) {
        self.stats.primitives += 1;
        self.stats.clip_input += 1;
        if self.flat {
            for i in 1..3 {
                v[i].diffuse = v[0].diffuse;
                v[i].specular = v[0].specular;
            }
        }
        let mut poly = Vec::from(v);
        for i in 0..self.planes() {
            if poly.iter().all(|v| plane(*v, i) >= 0.) {
                continue;
            }
            let mut a = *poly.last().unwrap();
            let mut next = Vec::with_capacity(poly.len() + 1);
            for b in poly {
                let (fa, fb) = (plane(a, i), plane(b, i));
                if (fa < 0.) != (fb < 0.) {
                    next.push(lerp(a, b, fa / (fa - fb)));
                }
                if fb >= 0. {
                    next.push(b);
                }
                a = b;
            }
            if next.len() < 3 {
                return;
            }
            poly = next;
        }
        let Some(a) = Screen::new(poly[0], self.vp) else {
            return;
        };
        for pair in poly[1..].windows(2) {
            let (Some(b), Some(c)) = (Screen::new(pair[0], self.vp), Screen::new(pair[1], self.vp))
            else {
                continue;
            };
            self.stats.clip_output += 1;
            self.face([a, b, c]);
        }
    }
    fn face(&mut self, mut vertices: [Screen; 3]) {
        let mut pts = vertices.map(Screen::xy);
        let area = edge(pts[0], pts[1], pts[2]);
        let front = (area > 0) != (self.raster[2] != 0);
        if area == 0 || self.raster[1] == if front { 2 } else { 3 } {
            return;
        }
        match self.raster[0] {
            1 => {
                for v in vertices {
                    self.dot(v, front);
                }
                return;
            }
            2 => {
                for i in 0..3 {
                    self.segment(vertices[i], vertices[(i + 1) % 3], front);
                }
                return;
            }
            _ => (),
        }
        if area < 0 {
            pts.swap(1, 2);
            vertices.swap(1, 2);
        }
        let bounds = |i: usize| {
            let v = pts.map(|xy| xy[i]);
            let min = *v.iter().min().unwrap();
            let max = *v.iter().max().unwrap();
            (((min + 255) >> 8) as i32, ((max >> 8) + 1) as i32)
        };
        let (x0, x1) = bounds(0);
        let (y0, y1) = bounds(1);
        let Some([left, top, right, bottom]) = intersect([x0, y0, x1, y1], self.bounds) else {
            return;
        };
        let edges = [(1, 2), (2, 0), (0, 1)];
        let threshold = edges.map(|(a, b)| i64::from(!top_left(pts[a], pts[b])));
        let inv = 1. / area.unsigned_abs() as f32;
        for y in top..bottom {
            for x in left..right {
                let p = [x as i64 * 256, y as i64 * 256];
                let weights = edges.map(|(a, b)| edge(pts[a], pts[b], p));
                if (0..3).any(|i| weights[i] < threshold[i]) {
                    continue;
                }
                let w = weights.map(|v| v as f32 * inv);
                let sum = |i: usize| {
                    w[0] * vertices[0].pos[i]
                        + w[1] * vertices[1].pos[i]
                        + w[2] * vertices[2].pos[i]
                };
                let (z, rhw) = (sum(2), sum(3));
                let f = [0, 1, 2].map(|i| w[i] * vertices[i].pos[3] / rhw);
                let interpolate = |v: [Color; 3]| {
                    std::array::from_fn(|i| f[0] * v[0][i] + f[1] * v[1][i] + f[2] * v[2][i])
                };
                self.pixel(
                    x,
                    y,
                    z,
                    front,
                    interpolate(vertices.map(|v| v.diffuse)),
                    interpolate(vertices.map(|v| v.specular)),
                );
            }
        }
    }
}
