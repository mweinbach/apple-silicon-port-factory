//! Independent numerical checks in the source domain.
use super::gpu::*;

fn near(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 0.0008),
        "got {actual:?}, expected {expected:?}"
    );
}

fn phase_input(outer: V, inner: [f32; 2]) -> Input {
    let mut vertices = vec![[17.; 4]; 16];
    vertices[0] = [1., -1., 0., 1.];
    vertices[4] = [-1., 1., 0., 1.];
    vertices[8] = [-1., -1., 0., 1.];
    vertices[3] = outer;
    vertices[7] = [inner[0], inner[1], 0., 0.];
    Input {
        count: 1,
        points: 4,
        vertices,
        uniform0: vec![],
        uniform1: vec![],
        push: vec![],
    }
}

pub fn authored(p: &Pipeline, quad: bool) {
    let draw = p.abi.draw(1, 4).unwrap();
    assert_eq!(draw.state[..5], [4, 3, 5, 9, if quad { 4 } else { 3 }]);
    assert_eq!(draw.threads_per_patch, 3);
    let unit = p.run(phase_input([1.; 4], [1.; 2]));
    let at = unit.pixel(1, 12, 10);
    let u = 12.5 / 64.;
    let v = 10.5 / 64.;
    eprintln!(
        "unit coverage {} depth/w/face {:?}, varying {at:?}",
        unit.covered(),
        unit.pixel(0, 12, 10)
    );
    // gain=1.5, total=(2+3)*1.5+4, third weight=4.5, output count=3.
    near(&unit.raw[8][..1], &[11.5]);
    for i in 0..3 {
        near(&unit.raw[9 + 5 * i][2..], &[11.5 / 32., 1.]);
        near(&unit.raw[13 + 5 * i][..1], &[(i + 1) as f32 * 1.5]);
    }
    near(&at, &[u, v, 19., 2. + if quad { 0. } else { 1. - u - v }]);
    near(
        &unit.pixel(0, 12, 10),
        &[11.5 / 32., 1., if quad { 1. } else { -1. }, 1.],
    );

    // The fourth outer level has no effect for a triangle. Ceil happens
    // before quantizing to half, even barely above an integer.
    let edge = f32::from_bits(2f32.to_bits() + 1);
    let tiny = f32::from_bits(1);
    let out = p.run(phase_input(
        [edge, 64.25, tiny, if quad { 1. } else { 0. }],
        [-2., 1.],
    ));
    assert_eq!(
        out.factors,
        if quad {
            vec![3., 64., 1., 1., 2., 2.]
        } else {
            vec![3., 64., 1., 2.]
        }
    );
    assert_eq!(out.raw[0][0].to_bits(), edge.to_bits());
    assert_eq!(out.raw[0][2].to_bits(), 1);
    assert!(out.covered() > 1000);
    let probe = out.pixel(1, 12, 10);
    assert!(probe[0] < u - 0.01 && probe[1] < v - 0.01);
    near(
        &probe[2..],
        &[19., edge - 2. + if quad { 0. } else { 1. - u - v }],
    );

    for discard in [0., -1., f32::NAN] {
        let out = p.run(phase_input([1., discard, 1., 1.], [4.; 2]));
        assert_eq!(out.factors[1], 0.);
        assert_eq!(out.covered(), 0);
    }
    // Cull the first of two patches. Both the raw offsets and the generated
    // vertices must keep the second patch's original primitive ID.
    let mut pair = phase_input([0.; 4], [1.; 2]);
    pair.count = 2;
    pair.vertices
        .extend(phase_input([4., 2., 4., 2.], [2., 4.]).vertices);
    let grid = p.run(pair);
    near(&grid.raw[24], &[4., 2., 4., 2.]);
    let a = grid.pixel(1, 12, 12);
    near(&a[2..], &[20., 6. + if quad { 0. } else { 1. - 25. / 64. }]);
    eprintln!(
        "two patches {:?}, (12,12) {a:?}, (37,37) {:?}",
        grid.factors,
        grid.pixel(1, 37, 37)
    );
    if quad {
        // Two horizontal intervals, four vertical. Interpolate u² and v²
        // independently along each axis. Swapping the inner factors fails.
        near(&a[..2], &[0.09765625, 0.048828125]);
        near(&grid.pixel(1, 37, 37), &[0.37890625, 0.357421875, 20., 6.]);
        // One center vertex. Subdivide each boundary independently. Check
        // interpolation on the first segment and the three uncut sides.
        for edge in 0..4 {
            let mut levels = [1.; 4];
            levels[edge] = 4.;
            let q = p.run(phase_input(levels, [2.; 2]));
            for (side, (x, y, axis)) in [(0, 12, 1), (12, 0, 0), (63, 12, 1), (12, 63, 0)]
                .into_iter()
                .enumerate()
            {
                let end = if side == edge { 0.25 } else { 1. };
                near(&[q.pixel(1, x, y)[axis]], &[end * 12. / 64. + 0.25 / 64.]);
            }
        }
    } else {
        // The first inner level is two. The only inner vertex is the
        // center, so u² and v² along the median interpolate as u/3.
        let center = 12.5 / 64. / 3.;
        near(&a[..2], &[center; 2]);
        near(
            &grid.pixel(1, 12, 0)[..2],
            &[(6. + 1. / 6.) / 64., 1. / 384.],
        );
        near(
            &grid.pixel(1, 0, 12)[..2],
            &[1. / 384., (3. + 1. / 6.) / 64.],
        );
        for ignored in [1., 8.] {
            let other = p.run(phase_input([4., 2., 4., 0.], [2., ignored]));
            near(&other.pixel(1, 12, 12)[..2], &[center; 2]);
            assert_eq!(other.factors, [4., 2., 4., 2.]);
            assert_eq!(other.raw[1][1], ignored);
        }
        assert_eq!(grid.pixel(1, 37, 37)[0], -99.);
    }
}

const TRI: [V; 3] = [
    [-0.75, -0.75, 0.25, 1.],
    [0.75, -0.75, 0.25, 1.],
    [0., 0.75, 0.25, 1.],
];

fn translate(x: f32, y: f32, z: f32) -> Vec<f32> {
    vec![1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., x, y, z, 1.]
}

fn extended(p: &Pipeline, slang: bool) {
    for (requested, level) in [(2.0001, 2.0001f32), (-4., 1.)] {
        let mut vertices = vec![];
        for (i, position) in TRI.iter().enumerate() {
            vertices.extend([*position, [2., i as f32, 3., 0.], [i as f32, 4., 5., 0.]]);
        }
        let mut push = translate(0., 0.25, 0.03125);
        push.extend([0.; 4]);
        let out = p.run(Input {
            count: 1,
            points: 3,
            vertices: vertices.clone(),
            uniform0: [translate(0., 0., 0.125), translate(0., 0., 0.0625)].concat(),
            uniform1: vec![requested],
            push,
        });
        near(
            &out.raw[0],
            &[level, level, level, if slang { 0. } else { level }],
        );
        near(&out.raw[1][..2], &[level; 2]);
        assert_eq!(out.factors, [level.ceil(); 4]);
        for i in 0..3 {
            let j = 2 + i * if slang { 2 } else { 3 };
            let mut pos = TRI[i];
            if slang {
                pos[3] = 0.;
            }
            near(&out.raw[j], &pos);
            near(
                &out.raw[j + 1][..3],
                &vertices[i * 3 + if slang { 2 } else { 1 }][..3],
            );
            if !slang {
                near(&out.raw[j + 2][..3], &vertices[i * 3 + 2][..3]);
            }
        }
        assert_eq!(out.covered(), 1152);
        near(&out.pixel(0, 32, 54), &[0.46875, 1., 1., 1.]);
        assert_eq!(out.pixel(0, 32, 10)[0], -99.);
        eprintln!(
            "extended levels {:?} pixels {} depth {}",
            out.factors,
            out.covered(),
            out.pixel(0, 32, 54)[0]
        );
    }
}

fn adaptive(p: &Pipeline, glsl: bool) {
    for factor in [5., 0.] {
        let out = p.run(Input {
            count: 1,
            points: 3,
            vertices: TRI.to_vec(),
            uniform0: [translate(0.875, 0., 0.), translate(0., 0., 0.125)].concat(),
            uniform1: vec![factor],
            push: vec![],
        });
        // Projected edge midpoint lengths are between 1 and 1.6 for
        // the first two edges, above 1.6 for the third.
        let outer = if factor > 1. { [2., 2., 1.] } else { [1.; 3] };
        near(&out.raw[0][..3], &outer);
        near(&out.factors[..3], &outer);
        for (i, pos) in TRI.iter().enumerate() {
            near(&out.raw[2 + i * 2], pos);
            if !glsl {
                near(&out.raw[3 + i * 2][..3], &[0., 0., 1.]);
            }
        }
        // This GLSL binary reads other invocations' same-phase per-patch
        // writes. Do not use the dependent color or mixed inner as oracles.
        if !glsl || factor <= 1. {
            let inner = if factor > 1. { 1.5f32 } else { 1. };
            near(&out.raw[1][..1], &[inner]);
            assert_eq!(out.factors[3], inner.ceil());
            near(&out.pixel(0, 52, 22), &[0.375, 1., 1., 1.]);
        }
        if !glsl {
            near(&out.pixel(1, 52, 22)[..3], &[0., 0., 1.]);
        }
        eprintln!(
            "adaptive observed factors {:?}, color {:?}, GLSL same-phase caveat={glsl}",
            out.factors,
            out.pixel(1, 52, 22)
        );
    }
}

fn terrain(p: &Pipeline, fragment: bool) {
    // Model-view and projection are deliberately non-symmetric. The
    // displaced center lands at pixel (32,32) with depth 0.34375.
    for (height, factor, cull) in [
        (0.75, 1., false),
        (0.5, 1.5, false),
        (0.75, 0., false),
        (0.75, 1., true),
    ] {
        let mut uniform0 = [
            translate(-0.046875, 0.015625, 0.03125),
            translate(0.0625, 0.125, 0.0625),
        ]
        .concat();
        uniform0.extend([1., 2., 3., 1.]);
        uniform0.resize(60, 0.);
        // Only the sixth plane rejects, and only after the control stage
        // samples the height texture and displaces the first control point.
        if cull {
            uniform0[57] = 1.;
            uniform0[59] = -7.21875;
        }
        uniform0.extend([0.25, factor, 48., 40., 36., 0., 0., 0.]);
        let mut vertices = vec![];
        for (x, y) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
            vertices.extend([
                [0.75 * x, height * y, 0.25, 1.],
                [x + 1., y + 2., 3., 0.],
                [0.5 + 0.25 * x, 0.5 + 0.25 * y, 0., 0.],
            ]);
        }
        let out = p.run(Input {
            count: 1,
            points: 4,
            vertices: vertices.clone(),
            uniform0,
            uniform1: vec![],
            push: vec![],
        });
        for (i, v) in vertices.iter().enumerate() {
            let n = [4, 3, 2][i % 3];
            near(&out.raw[2 + i][..n], &v[..n]);
        }
        eprintln!(
            "terrain factors {:?} coverage {} center {:?}",
            out.factors,
            out.covered(),
            out.pixel(0, 32, 32)
        );
        if cull {
            near(&out.raw[0], &[0.; 4]);
            near(&out.raw[1][..2], &[0.; 2]);
            assert_eq!(out.factors, [0., 0., 0., 0., 1., 1.]);
            assert_eq!(out.covered(), 0);
            if fragment {
                assert_eq!(out.pixel(7, 32, 32), [-99.; 4]);
            }
            continue;
        }
        let (a, b) = if factor == 0. {
            (1f32, 1f32)
        } else if height == 0.5 {
            (2., 3.)
        } else {
            (2., 2.)
        };
        let mean = (a + b) * 0.5;
        near(&out.raw[0], &[a, b, a, b]);
        near(&out.raw[1][..2], &[mean; 2]);
        assert_eq!(out.factors, [a, b, a, b, mean.ceil(), mean.ceil()]);
        near(&out.pixel(0, 32, 32), &[0.34375, 1., 1., 1.]);
        near(&out.pixel(1, 32, 32)[..3], &[1., 2., 3.]);
        near(&out.pixel(2, 32, 32)[..2], &[0.5, 0.5]);
        near(&out.pixel(3, 32, 32)[..3], &[0., 0.125, -0.25]);
        near(&out.pixel(5, 32, 32)[..3], &[0.0625, 0., 0.3125]);
        near(&out.pixel(6, 32, 32)[..3], &[0., -0.125, 0.25]);
        if a == 2. && b == 2. {
            // A generated center vertex, so normalization is observed
            // directly, independent of interior triangle ordering.
            let len = (1f32 + 2.125f32.powi(2) + 2.75f32.powi(2)).sqrt();
            near(
                &out.pixel(4, 32, 32)[..3],
                &[1. / len, 2.125 / len, 2.75 / len],
            );
            if fragment {
                // The original GLSL fragment sees height 127.5 at the
                // center. Only layer four contributes. Evaluate its diffuse
                // term, fog and alpha independently on the CPU.
                let diffuse = (1. + 2. * 2.125 + 3. * 2.75) / (14f32.sqrt() * len);
                let scale = (0.5 + diffuse) * 32.5 / 55.;
                let visibility = (-(0.34375f32 * 0.025).powi(2)).exp();
                let color =
                    |layer: f32, fog: f32| visibility * scale * layer + (1. - visibility) * fog;
                let expected = [
                    color(0.25, 0.47),
                    color(0.5, 0.5),
                    color(0.75, 0.67),
                    visibility,
                ];
                let actual = out.pixel(7, 32, 32);
                eprintln!("original terrain fragment {actual:?}, expected {expected:?}");
                near(&actual, &expected);
            }
        }
    }
}

pub fn original(p: &Pipeline, name: &str) {
    match name.split('/').next().unwrap() {
        "extended_dynamic_state2" => extended(p, name.contains("/slang/")),
        "patch_control_points" => adaptive(p, name.contains("/glsl/")),
        "terrain_tessellation" => terrain(p, name == super::TERRAIN),
        _ => unreachable!(),
    }
}
