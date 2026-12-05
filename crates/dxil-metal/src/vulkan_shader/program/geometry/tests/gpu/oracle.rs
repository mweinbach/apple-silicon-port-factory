//! Independent numeric expectations for the opt-in fixtures. Build the
//! original Vulkan byte images, derive positions and normals analytically,
//! and compare raster samples away from coverage edges. No generated Metal,
//! CPU execution of the translated IR, or GPU output feeds this reference.

use super::*;
use Semantic::{Location as L, PointSize, Position};

#[derive(Clone, Copy, Debug)]
pub(super) enum Word {
    Raw(u32),
    Float(f32),
}
use Word::{Float, Raw};
impl Word {
    pub fn bits(self) -> u32 {
        match self {
            Raw(n) => n,
            Float(x) => x.to_bits(),
        }
    }
    pub fn matches(self, got: u32) -> bool {
        match self {
            Raw(n) => got == n,
            Float(x) => (f32::from_bits(got) - x).abs() < 0.00004 * (1. + x.abs()),
        }
    }
}

type P = [f32; 4];
type V = [f32; 3];
type Fields = Vec<(Semantic, Vec<Word>)>;
fn floats(xs: impl IntoIterator<Item = f32>) -> Vec<Word> {
    xs.into_iter().map(Float).collect()
}
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|k| a[k] - b[k])
}
fn cross([a, b, c]: V, [x, y, z]: V) -> V {
    [b * z - c * y, c * x - a * z, a * y - b * x]
}
fn normal([x, y, z]: V, scale: f32) -> V {
    [(0.25 * x - y) / scale, x, 2. * z]
}
fn world([x, y, z]: V) -> V {
    [-0.75 * y + 0.1, x + 0.25 * y - 0.05, 0.5 * z + 0.25]
}
fn project([x, y, z]: V) -> P {
    [
        0.9 * x - 0.03,
        0.8 * y + 0.04,
        0.75 * z + 0.05,
        1. + 0.15 * x,
    ]
}
fn screen([x, y, _, w]: P) -> [f32; 2] {
    [x, y].map(|v| (1. + v / w) * SIDE as f32 * 0.5)
}

enum Image {
    Lines(Vec<[P; 2]>),
    Materials(Vec<[(P, V); 3]>),
    Arrays([[(P, [f32; 2]); 3]; 2]),
    Fixture(Output),
}

pub(super) struct Case {
    pub primitives: u32,
    pub words: Vec<Vec<Word>>,
    image: Image,
}

fn record(dst: &mut [Word], r: &Record, index: u32, fields: Fields) {
    assert_eq!(fields.len(), r.fields.len());
    for (semantic, data) in fields {
        let (offset, f) = r
            .fields
            .iter()
            .find(|(_, f)| f.semantic == semantic)
            .unwrap();
        assert_eq!(data.len(), f.lanes as usize);
        let base = (index * r.words + offset) as usize;
        dst[base..base + data.len()].copy_from_slice(&data);
    }
}

impl Case {
    fn new(i: &Interface, primitives: u32, image: Image) -> Self {
        let words = i
            .plan(primitives)
            .unwrap()
            .bytes
            .into_iter()
            .map(|n| vec![Raw(GUARD); n as usize / 4 + 16])
            .collect();
        Self {
            primitives,
            words,
            image,
        }
    }
    fn input(&mut self, i: &Interface, row: u32, fields: Fields) {
        record(&mut self.words[0], &i.input, row, fields);
    }
    fn stream(
        &mut self,
        i: &Interface,
        tid: u32,
        vertices: Vec<(u32, Fields)>,
        indices: &[u32],
        overflow: bool,
    ) {
        let base = tid * i.modes.max_vertices;
        let start = tid * i.indices_per_invocation;
        let count = if overflow { 0 } else { indices.len() as u32 };
        let args = [
            count,
            1,
            start,
            0,
            vertices.len() as u32,
            u32::from(overflow),
        ]
        .map(Raw);
        self.words[3][6 * tid as usize..6 * tid as usize + 6].copy_from_slice(&args);
        for (n, &idx) in indices.iter().enumerate() {
            self.words[2][start as usize + n] = Raw(base + idx);
        }
        for (n, (strip, fields)) in vertices.into_iter().enumerate() {
            let index = base + n as u32;
            self.words[1][(index * i.vertex.words) as usize] = Raw(strip);
            record(&mut self.words[1], &i.vertex, index, fields);
        }
    }
    fn resource(&mut self, b: &Binding, values: impl IntoIterator<Item = f32>) {
        let data = floats(values);
        assert_eq!(data.len() * 4, b.min_bytes as usize);
        self.words[b.slot as usize][..data.len()].copy_from_slice(&data);
    }
}

pub(super) fn case(i: &Interface, name: &str) -> Case {
    match name {
        "glsl" | "slang" => lines(i, name == "slang"),
        "pass_through" | "pass_sin_offset" | "gen_normals" => materials(i, name),
        "arrays" => arrays(i),
        "point_input" | "line_input" | "points" | "lines" | "triangles" | "overflow" => {
            fixture_case(i, name == "overflow")
        }
        _ => panic!("unknown fixture"),
    }
}

fn arrays(i: &Interface) -> Case {
    let mut tris = [[([0.; 4], [0.; 2]); 3]; 2];
    let mut c = Case::new(i, 1, Image::Arrays(tris));
    assert_eq!(i.bindings[0].slot, 4);
    // Preserve the guard in the gaps of the padded uniform array.
    c.words[4][4] = Float(-1.25);
    c.words[4][12] = Float(2.5);
    for (j, tri) in tris.iter_mut().enumerate() {
        let mut vertices = Vec::new();
        for (k, (x, y, w)) in [(-0.3, -0.5, 0.6), (0.33, -0.3, 1.4), (0., 0.5, 1.9)]
            .into_iter()
            .enumerate()
        {
            let row = (2 * k + j) as u32;
            let id = 7 + row;
            let pos = [(x + j as f32 - 0.5) * w, y * w, 0.5 * w, w];
            c.input(
                i,
                row,
                vec![
                    (L(0), floats(pos)),
                    (Semantic::VertexIndex, vec![Raw(id)]),
                    (Semantic::InstanceIndex, vec![Raw(3)]),
                ],
            );
            let values = [(id + 3 * j as u32) as f32 - 1.25, id as f32 * 2.5];
            tri[k] = (pos, values);
            vertices.push((
                k as u32,
                vec![
                    (Position, floats(pos)),
                    (L(2), vec![Float(values[0])]),
                    (L(3), vec![Float(values[1])]),
                ],
            ));
        }
        c.stream(i, j as u32, vertices, &[0, 1, 2], false);
    }
    c.image = Image::Arrays(tris);
    c
}

fn lines(i: &Interface, slang: bool) -> Case {
    let mut c = Case::new(i, 2, Image::Lines(vec![]));
    let mut segments = Vec::new();
    let linked = i.stages[0].stage == Source::Vertex;
    assert_eq!(i.bindings.len(), 1);
    let b = &i.bindings[0];
    assert_eq!(b.resource, Resource::Uniform { set: 0, binding: 1 });
    // Three noncommuting column-major transforms. The Slang module
    // reconstructs transposed matrices and uses row-vector products.
    c.resource(
        b,
        [
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0.1, -0.06, 0., 1., 0.8, 0., 0., 0.,
            0.1, 0.75, 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 1., 0., 0., 0., 0., 1., 0., 0., 0.,
            0., 0.5, 0., -0.03, 0.04, 0.1, 1.,
        ],
    );
    for (p, y) in [-0.43, 0.39].into_iter().enumerate() {
        for (v, [x, h, z]) in [
            [-0.8, y - 0.1, 0.35],
            [-0.4, y - 0.1, 0.45],
            [-0.6, y + 0.2, 0.4],
        ]
        .into_iter()
        .enumerate()
        {
            let normal = if v == 0 { [8., 0., 0.] } else { [-1., 3., 5.] };
            let fields = if linked {
                let mut pos = floats([x, h, z]);
                if slang {
                    pos.push(Float(9.));
                }
                vec![(L(0), pos), (L(1), floats(normal))]
            } else {
                vec![(Position, floats([x, h, z, 1.])), (L(0), floats(normal))]
            };
            c.input(i, (p * 3 + v) as u32, fields);
        }
        let segment = [-0.6, 0.2].map(|x| {
            [
                0.8 * (x + 0.1) + 0.1 * (y - 0.06) - 0.03,
                0.75 * (y - 0.06) + 0.04,
                0.3,
                1.,
            ]
        });
        segments.push(segment);
        let vertices = segment
            .into_iter()
            .zip([[1., 0., 0.], [0., 0., 1.]])
            .enumerate()
            .map(|(v, (pos, color))| {
                (
                    v as u32,
                    vec![(Position, floats(pos)), (L(0), floats(color))],
                )
            })
            .collect();
        c.stream(i, p as u32, vertices, &[0, 1], false);
    }
    c.image = Image::Lines(segments);
    c
}

fn materials(i: &Interface, name: &str) -> Case {
    let mut c = Case::new(i, 2, Image::Materials(vec![]));
    let linked = i.stages[0].stage == Source::Vertex;
    for b in &i.bindings {
        match b.resource {
            Resource::Uniform { set: 0, binding: 0 } => {
                let mut u = vec![2.5; 32];
                u.extend([
                    0.9, 0., 0., 0.15, 0., 0.8, 0., 0., 0., 0., 0.75, 0., -0.03, 0.04, 0.05, 1.,
                ]);
                c.resource(b, u);
            }
            Resource::Push => {
                let scale = 0.75;
                // Zero leading pivot, shear, translation and nonuniform
                // scale. Elapsed time occupies byte 76 immediately after vec3.
                c.resource(
                    b,
                    [
                        0., 1., 0., 0., -scale, 0.25, 0., 0., 0., 0., 0.5, 0., 0.1, -0.05, 0.25,
                        1., 2., 3., 4., 0.27, 5., 6.,
                    ],
                );
            }
            _ => panic!("unexpected material descriptor"),
        }
    }
    let mut tris = Vec::new();
    for (p, x) in [-0.48, 0.46].into_iter().enumerate() {
        let pos = [
            [x - 0.27, -0.46, 0.1],
            [x + 0.29, -0.32, 0.35],
            [x - 0.09, 0.43, 0.22],
        ];
        let face = normal(cross(sub(pos[1], pos[0]), sub(pos[2], pos[0])), 0.75);
        let mut vertices = Vec::new();
        let mut tri = [([0.; 4], [0.; 3]); 3];
        for (v, object) in pos.into_iter().enumerate() {
            let uv = [v as f32 * 0.25, p as f32 + 0.125];
            let n = [[1., 0.5, 0.7], [0.2, 1., 0.8], [-0.3, 0.1, 1.2]][v];
            let mut normal = normal(n, 0.75);
            let mut world = world(object);
            let index = Raw(0xf123_4000 + p as u32 * 16 + v as u32);
            let input = if linked {
                vec![
                    (L(0), floats(object)),
                    (L(1), floats(n)),
                    (L(2), floats(uv)),
                ]
            } else {
                let mut fields = vec![
                    (L(0), floats(uv)),
                    (L(1), floats(normal)),
                    (L(2), floats(world)),
                    (L(3), floats(object)),
                    (L(4), vec![index]),
                ];
                if name != "pass_sin_offset" {
                    fields.push((Position, floats(project(world))));
                }
                fields
            };
            c.input(i, (p * 3 + v) as u32, input);
            if name == "gen_normals" {
                normal = face;
            }
            if name == "pass_sin_offset" {
                let phase = (world[0] * world[1] * 2.).abs() + 0.27 * 5.;
                world[0] += 0.2 * phase.sin();
                world[1] += 0.2 * phase.cos();
            }
            let clip = project(world);
            tri[v] = (clip, normal);
            let mut fields = vec![
                (Position, floats(clip)),
                (L(0), floats(uv)),
                (L(1), floats(normal)),
                (L(2), floats(world)),
                (L(3), floats(object)),
            ];
            // The original vertex entry never writes this member. The
            // standalone test supplies and checks high-bit values instead.
            if !linked {
                fields.push((L(4), vec![index]));
            }
            vertices.push((v as u32, fields));
        }
        c.stream(i, p as u32, vertices, &[0, 1, 2], false);
        tris.push(tri);
    }
    c.image = Image::Materials(tris);
    c
}

fn quad(p: u32) -> [P; 4] {
    let x = p as f32 * 0.5 - 0.5;
    [(-0.20, -0.37), (0.20, -0.37), (-0.20, 0.28), (0.20, 0.28)].map(|(dx, y)| [x + dx, y, 0.5, 1.])
}

fn fixture_case(i: &Interface, overflow: bool) -> Case {
    let mut c = Case::new(i, 3, Image::Fixture(i.modes.output));
    assert_eq!(i.stages[0].specialization, [(7, 19)]);
    let n = i.modes.input.vertices();
    for p in 0..3 {
        for (v, pos) in quad(p).into_iter().take(n as usize).enumerate() {
            c.input(i, n * p + v as u32, vec![(Position, floats(pos))]);
        }
        for invocation in 0..2 {
            let tid = p * 2 + invocation;
            if p == 1 {
                c.stream(i, tid, vec![], &[], false);
                continue;
            }
            let mut vertices = vec![];
            for (v, (index, strip)) in [
                (0, 0),
                (1, 1),
                (2, 0),
                (2, 1),
                (2, 2),
                (0, 0),
                (1, 1),
                (2, 2),
                (3, 3),
            ]
            .into_iter()
            .enumerate()
            {
                let value = 19 + 10 * p + invocation + v as u32;
                let pos = match i.modes.input {
                    Input::Points => quad(p)[0],
                    Input::Lines => quad(p)[index & 1],
                    _ => quad(p)[index],
                };
                let mut fields = vec![(Position, floats(pos)), (L(3), vec![Raw(value)])];
                if i.modes.output == Output::Points {
                    fields.push((PointSize, vec![Float(3.)]));
                }
                vertices.push((strip, fields));
            }
            let indices: &[u32] = match i.modes.output {
                Output::Points => &[0, 1, 2, 3, 4, 5, 6, 7, 8],
                Output::LineStrip => &[0, 1, 2, 3, 3, 4, 5, 6, 6, 7, 7, 8],
                Output::TriangleStrip if overflow => {
                    vertices.truncate(3);
                    &[]
                }
                Output::TriangleStrip => &[2, 3, 4, 5, 6, 7, 6, 8, 7],
            };
            c.stream(i, tid, vertices, indices, overflow);
        }
    }
    c
}

fn barycentric([x, y]: [f32; 2], [[a, b], [c, d], [e, f]]: [[f32; 2]; 3]) -> [f32; 3] {
    let det = (d - f) * (a - e) + (e - c) * (b - f);
    let u = ((d - f) * (x - e) + (e - c) * (y - f)) / det;
    let v = ((f - b) * (x - e) + (a - e) * (y - f)) / det;
    [u, v, 1. - u - v]
}

fn shade(tri: &[(P, V); 3], weights: [f32; 3]) -> P {
    // Perspective interpolation followed by the original normal display.
    // Normalization cancels the common perspective denominator.
    let n: V =
        std::array::from_fn(|k| (0..3).map(|j| weights[j] * tri[j].1[k] / tri[j].0[3]).sum());
    let length = n.iter().map(|x| x * x).sum::<f32>().sqrt();
    let [r, g, b] = n.map(|x| 0.5 + 0.5 * x / length);
    [r, g, b, 1.]
}

fn near(actual: P, expected: P, tolerance: f32, xy: [f32; 2]) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() <= tolerance),
        "pixel {xy:?}: got {actual:?}, expected {expected:?} within {tolerance}"
    );
}

impl Case {
    pub fn check_image(&self, pixels: &[P]) {
        let mut covered = [0usize; 2];
        for (idx, &pixel) in pixels.iter().enumerate() {
            let xy = [(idx % SIDE) as f32 + 0.5, (idx / SIDE) as f32 + 0.5];
            match &self.image {
                Image::Lines(lines) => {
                    if pixel == [0.; 4] {
                        continue;
                    }
                    let j = usize::from(xy[1] > SIDE as f32 / 2.);
                    let [[x0, y], [x1, _]] = lines[j].map(screen);
                    let t = (xy[0] - x0) / (x1 - x0);
                    assert!((xy[1] - y).abs() < 0.6 && (-0.03..1.03).contains(&t));
                    near(pixel, [1. - t, 0., t, 1.], 0.03, xy);
                    covered[j] += 1;
                }
                Image::Materials(tris) => {
                    let mut outside = true;
                    for (j, tri) in tris.iter().enumerate() {
                        let w = barycentric(xy, tri.map(|v| screen(v.0)));
                        outside &= w.iter().any(|x| *x < -0.02);
                        if w.iter().all(|x| *x > 0.02) {
                            near(pixel, shade(tri, w), 0.001, xy);
                            covered[j] += 1;
                        }
                    }
                    if outside {
                        assert_eq!(pixel, [0.; 4], "unexpected coverage at {xy:?}");
                    }
                }
                Image::Arrays(tris) => {
                    let j = usize::from(xy[0] > SIDE as f32 / 2.);
                    let tri = &tris[j];
                    let w = barycentric(xy, tri.map(|v| screen(v.0)));
                    if w.iter().all(|x| *x > 0.02) {
                        // NoPerspective ignores the deliberately unequal clip w.
                        let channel = |k: usize| (0..3).map(|v| w[v] * tri[v].1[k]).sum();
                        near(pixel, [channel(0), channel(1), 2.5, 1.], 0.004, xy);
                        covered[j] += 1;
                    } else if w.iter().any(|x| *x < -0.02) {
                        assert_eq!(pixel, [0.; 4], "unexpected coverage at {xy:?}");
                    }
                }
                Image::Fixture(topology) => {
                    let j = usize::from(xy[0] > SIDE as f32 / 2.);
                    let p = j as u32 * 2;
                    let [[x0, y0], _, _, [x1, y1]] = quad(p).map(screen);
                    let [x, y] = xy;
                    let base = 20. + 10. * p as f32; // last invocation wins
                    if *topology == Output::TriangleStrip {
                        let u = (x - x0) / (x1 - x0);
                        let v = (y - y0) / (y1 - y0);
                        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                            assert_eq!(pixel, [0.; 4]);
                        } else if (u + v - 1.).abs() > 0.02 {
                            let first = if u + v < 1. { 5. } else { 6. };
                            near(pixel, [base + first, 0.25, 0.5, 1.], 0., xy);
                            covered[j] += 1;
                        }
                    } else if pixel != [0.; 4] {
                        let v = pixel[0] - base;
                        near(pixel, [base + v, 0.25, 0.5, 1.], 0., xy);
                        if *topology == Output::Points {
                            assert!([5., 6., 7., 8.].contains(&v));
                            let [cx, cy] = screen(quad(p)[v as usize - 5]);
                            assert!((x - cx).abs() <= 1.51 && (y - cy).abs() <= 1.51);
                        } else {
                            assert!([5., 6., 7.].contains(&v));
                            let [a, b] =
                                [v as usize - 5, v as usize - 4].map(|k| screen(quad(p)[k]));
                            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                            let distance = ((x - a[0]) * dy - (y - a[1]) * dx).abs() / dx.hypot(dy);
                            assert!(
                                distance < 0.8,
                                "line gap or wrong provoking vertex at {xy:?}"
                            );
                        }
                        covered[j] += 1;
                    }
                }
            }
        }
        assert!(
            covered.iter().all(|n| *n >= 15),
            "too little coverage: {covered:?}"
        );
        if matches!(self.image, Image::Fixture(Output::Points)) {
            assert_eq!(covered, [36, 36]);
        }
        eprintln!("  checked covered pixels {covered:?}");
    }
}
