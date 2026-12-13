//! Fixed-function vertex transforms, material selection, lighting and vertex
//! fog. Adapted from Wine 12 dlls/wined3d/{device,stateblock,utils}.c
//! (LGPL-2.1-or-later). Matrices use D3D row-vector order.
use super::*;

type Vec3 = [f32; 3];
fn xyz(v: Color) -> Vec3 {
    [v[0], v[1], v[2]]
}
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|i| a[i] - b[i])
}
fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn unit(v: Vec3) -> Vec3 {
    let n = dot(v, v).sqrt();
    if n > 0. {
        v.map(|x| x / n)
    } else {
        [0.; 3]
    }
}
fn apply(v: Color, m: &Matrix) -> Color {
    std::array::from_fn(|i| v[0] * m[0][i] + v[1] * m[1][i] + v[2] * m[2][i] + v[3] * m[3][i])
}
fn inverse_transpose(m: &Matrix, legacy: bool) -> Matrix {
    let mut a = *m;
    let mut b = [[0.; 4]; 4];
    let n = if legacy { 3 } else { 4 };
    for (i, row) in b.iter_mut().enumerate() {
        row[i] = 1.;
    }
    let transpose = |v: &Matrix| std::array::from_fn(|i| std::array::from_fn(|j| v[j][i]));
    for col in 0..n {
        let pivot = (col..n)
            .max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))
            .unwrap();
        let k = a[pivot][col];
        if k == 0. {
            return transpose(m);
        }
        a.swap(pivot, col);
        b.swap(pivot, col);
        for j in 0..n {
            a[col][j] /= k;
            b[col][j] /= k;
        }
        for i in 0..n {
            if i == col {
                continue;
            }
            let k = a[i][col];
            for j in 0..n {
                a[i][j] -= k * a[col][j];
                b[i][j] -= k * b[col][j];
            }
        }
    }
    transpose(&b)
}

struct Light {
    kind: u32,
    position: Vec3,
    direction: Vec3,
    ambient: Vec3,
    diffuse: Vec3,
    specular: Vec3,
    range: f32,
    falloff: f32,
    attenuation: Vec3,
    theta: f32,
    phi: f32,
}
impl Light {
    fn new(raw: &LightData, view: &Matrix) -> Self {
        let a = raw.map(f32::from_bits);
        let kind = raw[0];
        let vector = |start: usize| [a[start], a[start + 1], a[start + 2]];
        let position = xyz(apply([a[13], a[14], a[15], 1.], view));
        let direction = unit(xyz(apply([a[16], a[17], a[18], 0.], view)));
        Self {
            kind,
            position,
            direction: if kind == 3 {
                direction.map(|v| -v)
            } else {
                direction
            },
            ambient: vector(9),
            diffuse: vector(1),
            specular: vector(5),
            range: a[19],
            falloff: a[20],
            attenuation: vector(21),
            theta: (a[24] * 0.5).cos(),
            phi: (a[25] * 0.5).cos(),
        }
    }
    fn incident(&self, eye: Vec3, legacy: bool) -> Option<(Vec3, f32)> {
        if self.kind == 3 {
            return Some((self.direction, 1.));
        }
        if self.kind == 4 {
            return Some((unit(self.position), 1.));
        }
        let delta = sub(self.position, eye);
        let distance = dot(delta, delta).sqrt();
        if distance > self.range || (legacy && distance >= self.range) {
            return None;
        }
        let d = if legacy {
            (self.range - distance) / self.range
        } else {
            distance
        };
        let k = dot(self.attenuation, [1., d, d * d]);
        let dir = unit(delta);
        let cone = if self.kind != 2 {
            1.
        } else {
            let z = -dot(dir, self.direction);
            if z > self.theta {
                1.
            } else if z <= self.phi {
                0.
            } else {
                ((z - self.phi) / (self.theta - self.phi)).powf(self.falloff)
            }
        };
        Some((dir, if legacy { cone * k } else { cone / k }))
    }
}

struct Transform {
    modelview: Matrix,
    normal: Matrix,
    clip: Matrix,
}
pub(super) struct Lighting<'a> {
    state: &'a BlockState,
    transforms: Vec<Transform>,
    lights: Vec<Light>,
    legacy: bool,
}

impl<'a> Lighting<'a> {
    pub fn new(device: usize, state: &'a BlockState, lights: &[LightData]) -> Result<Self, i32> {
        let root = access::<Device, _>(device, |d| d.root.key()).ok_or(INVALID)?;
        let legacy = access::<Root, _>(root, |d| d.flags & 0x100 != 0).ok_or(INVALID)?;
        let weights = state.rs[151];
        if weights > 3 || (weights != 0 && state.rs[167] != 0) {
            return Err(NOT_AVAILABLE);
        }
        let view = &state.transforms[2];
        let projection = &state.transforms[3];
        let transforms = (0..=weights as usize)
            .map(|i| {
                let modelview = mul_matrix(&state.transforms[256 + i], view);
                Transform {
                    normal: inverse_transpose(&modelview, legacy),
                    clip: mul_matrix(&modelview, projection),
                    modelview,
                }
            })
            .collect();
        let mut lights: Vec<_> = lights.iter().map(|d| Light::new(d, view)).collect();
        lights.sort_by_key(|light| match light.kind {
            3 => 0,
            1 => 1,
            2 => 2,
            _ => 3,
        });
        Ok(Self {
            state,
            transforms,
            lights,
            legacy,
        })
    }

    pub fn process(&self, input: &VertexInput) -> Result<VertexOutput, i32> {
        let mut position = input.position;
        position[3] = 1.;
        let mut clip = [0.; 4];
        let mut camera = [0.; 4];
        let mut normal = [0.; 3];
        let mut remaining = 1.;
        for (i, m) in self.transforms.iter().enumerate() {
            let weight = if i + 1 == self.transforms.len() {
                remaining
            } else {
                let weight = input.weights.ok_or(INVALID)?[i];
                remaining -= weight;
                weight
            };
            let eye = apply(position, &m.modelview);
            let pos = apply(position, &m.clip);
            for j in 0..4 {
                clip[j] += weight * pos[j];
                camera[j] += weight * eye[j];
            }
            if let Some(mut v) = input.normal {
                v[3] = 0.;
                let n = apply(v, &m.normal);
                for j in 0..3 {
                    normal[j] += weight * n[j];
                }
            }
        }
        let eye = xyz(camera).map(|v| v / camera[3]);
        let state = self.state;
        let rs = &state.rs;
        let lit = rs[137] != 0;
        let mut diffuse = input.diffuse.unwrap_or([1.; 4]);
        let mut specular = input.specular.unwrap_or([0.; 4]);
        if lit {
            if rs[143] != 0 {
                normal = unit(normal);
            }
            let material = |offset: usize, source: usize| -> Color {
                let color = match rs[source] {
                    1 if rs[141] != 0 => input.diffuse,
                    2 if rs[141] != 0 => input.specular,
                    _ => None,
                };
                color.unwrap_or_else(|| std::array::from_fn(|i| state.material[offset + i]))
            };
            let md = material(0, 145);
            let ma = material(4, 147);
            let ms = if rs[29] == 0 && (rs[141] == 0 || rs[146] == 0) {
                [0.; 4]
            } else {
                material(8, 146)
            };
            let me = material(12, 148);
            let power = if rs[29] != 0 { state.material[16] } else { 0. };
            let [b, g, r, _] = rs[139].to_le_bytes();
            let mut ambient = [r, g, b].map(|v| f32::from(v) / 255.);
            let mut diffuse_sum = [0.; 3];
            let mut specular_sum = [0.; 3];
            let viewer = if rs[142] != 0 {
                unit(eye)
            } else {
                [0., 0., 1.]
            };
            for light in &self.lights {
                let Some((direction, attenuation)) = light.incident(eye, self.legacy) else {
                    continue;
                };
                let lambert = dot(direction, normal).clamp(0., 1.);
                let h = dot(unit(sub(direction, viewer)), normal);
                let highlight = if lambert > 0. && h > 0. && (!self.legacy || power > 0.) {
                    h.powf(power)
                } else {
                    0.
                };
                for i in 0..3 {
                    ambient[i] += light.ambient[i] * attenuation;
                    diffuse_sum[i] += light.diffuse[i] * lambert * attenuation;
                    specular_sum[i] += light.specular[i] * highlight * attenuation;
                }
            }
            for i in 0..3 {
                diffuse[i] = ambient[i] * ma[i] + diffuse_sum[i] * md[i] + me[i];
                specular[i] = specular_sum[i] * ms[i];
            }
            diffuse[3] = md[3];
            specular[3] = if self.legacy { 0. } else { ms[3] };
        }
        let fog = if rs[48] != 0 {
            dot(eye, eye).sqrt()
        } else {
            eye[2].abs()
        };
        let [start, end, density] = [rs[36], rs[37], rs[38]].map(f32::from_bits);
        specular[3] = match rs[140] {
            1 => (-fog * density).exp(),
            2 => (-fog * fog * density * density).exp(),
            3 => (end - fog) / (end - start),
            _ => specular[3],
        };
        Ok(VertexOutput {
            clip,
            diffuse: diffuse.map(|v| v.clamp(0., 1.)),
            specular: specular.map(|v| v.clamp(0., 1.)),
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct VertexOutput {
    pub clip: Color,
    pub diffuse: Color,
    pub specular: Color,
}
pub(super) fn viewport_transform(clip: Color, vp: [f32; 6]) -> Color {
    let [x, y, z, w] = clip;
    let [left, top, width, height, min, max] = vp;
    let span = max.max(min + 0.001) - min;
    [
        (x / w) * width * 0.5 + (left + width * 0.5),
        (-y / w) * height * 0.5 + (top + height * 0.5),
        z / w * span + min,
        w.recip(),
    ]
}
