//! Modified Utah Teapot. Martin Newell, University of Utah, 1975.
//! The University makes the model available for any use:
//! https://graphics.cs.utah.edu/teapot/
//! Radius and edge profiles follow James E. Blinn's compact description,
//! "What, Teapots Again?" (1987), with a curved, closed base added.
//! Tessellate the cubic curves directly, including analytic derivatives,
//! sharing samples along patch joins and avoiding collapsed pole triangles.

use super::super::math::vec3_cross;
use super::{v, vec3_normalize_val, Geometry, Hr, Weld};

const STEPS: usize = 6;
const BODY: [[f32; 2]; 13] = [
    [1.4, 2.25],
    [1.3375, 2.38125],
    [1.4375, 2.38125],
    [1.5, 2.25],
    [1.75, 1.725],
    [2., 1.2],
    [2., 0.75],
    [2., 0.3],
    [1.5, 0.075],
    [1.5, 0.],
    [1.5, -0.075],
    [1.425, -0.15],
    [0., -0.15],
];
const LID: [[f32; 2]; 7] = [
    [0., 3.],
    [0.8, 3.],
    [0., 2.7],
    [0.2, 2.55],
    [0.4, 2.4],
    [1.3, 2.4],
    [1.3, 2.25],
];

// Inner and outer outlines and the half-patch's pair of Z controls.
const HANDLE: [[f32; 5]; 7] = [
    [-1.6, 1.875, -1.5, 2.1, 0.3],
    [-2.3, 1.875, -2.5, 2.1, 0.3],
    [-2.7, 1.875, -3., 2.1, 0.3],
    [-2.7, 1.65, -3., 1.65, 0.3],
    [-2.7, 1.425, -3., 1.2, 0.3],
    [-2.5, 0.975, -2.65, 0.7875, 0.3],
    [-2., 0.75, -1.9, 0.45, 0.3],
];
const SPOUT: [[f32; 5]; 7] = [
    [1.7, 1.275, 1.7, 0.45, 0.66],
    [2.6, 1.275, 3.1, 0.675, 0.66],
    [2.3, 1.95, 2.4, 1.875, 0.25],
    [2.7, 2.25, 3.3, 2.25, 0.25],
    [2.8, 2.325, 3.525, 2.34375, 0.25],
    [2.9, 2.325, 3.45, 2.3625, 0.15],
    [2.8, 2.25, 3.2, 2.25, 0.15],
];

fn weights(step: usize) -> ([f32; 4], [f32; 4]) {
    let b = step as f32 / STEPS as f32;
    let a = 1. - b;
    (
        [a * a * a, 3. * a * a * b, 3. * a * b * b, b * b * b],
        [
            -3. * a * a,
            3. * a * a - 6. * a * b,
            6. * a * b - 3. * b * b,
            3. * b * b,
        ],
    )
}
fn blend<const N: usize>(points: &[[f32; N]], basis: [f32; 4]) -> [f32; N] {
    std::array::from_fn(|j| {
        basis
            .iter()
            .enumerate()
            .map(|(i, &w)| points[i][j] * w)
            .sum()
    })
}

fn lathe([r, y]: [f32; 2], around: usize) -> [[f32; 3]; 4] {
    let k = r * 0.56;
    [[r, y, 0.], [r, y, k], [k, y, r], [0., y, r]].map(|[x, y, z]| match around {
        0 => [x, y, z],
        1 => [-z, y, x],
        2 => [-x, y, -z],
        _ => [z, y, -x],
    })
}

fn sweep([x, y, a, b, z]: [f32; 5], around: usize) -> [[f32; 3]; 4] {
    if around == 0 {
        [[x, y, 0.], [x, y, z], [a, b, z], [a, b, 0.]]
    } else {
        [[a, b, 0.], [a, b, -z], [x, y, -z], [x, y, 0.]]
    }
}

fn add_surface<const N: usize>(
    mesh: &mut Geometry,
    profiles: &[[f32; N]],
    sections: usize,
    pole: Option<usize>,
    curve: fn([f32; N], usize) -> [[f32; 3]; 4],
) {
    let patches = (profiles.len() - 1) / 3;
    let sides = sections * STEPS;
    let mut old = Vec::<u32>::new();
    for row in 0..=patches * STEPS {
        let patch = (row / STEPS).min(patches - 1);
        let (w, dw) = weights(row - patch * STEPS);
        let profile = &profiles[3 * patch..3 * patch + 4];
        let horizontal = blend(profile, w);
        let tangent = blend(profile, dw);
        let mut ring = Vec::with_capacity(sides);
        for side in 0..sides {
            if pole == Some(row) && side != 0 {
                ring.push(ring[0]);
                continue;
            }
            let section = side / STEPS;
            let (u, du) = weights(side % STEPS);
            let cross_section = curve(horizontal, section);
            let [x, y, z] = blend(&cross_section, u);
            let normal = if pole == Some(row) {
                v(0., if row == 0 { 1. } else { -1. }, 0.)
            } else {
                let [ax, ay, az] = blend(&cross_section, du);
                let [bx, by, bz] = blend(&curve(tangent, section), u);
                vec3_normalize_val(vec3_cross(v(ax, ay, az), v(bx, by, bz)))
            };
            ring.push(mesh.vertices.len() as u32);
            mesh.vertex(v(0.25 * x, 0.25 * (y - 1.32), 0.25 * z), normal);
        }
        if !old.is_empty() {
            for i in 0..sides {
                let j = (i + 1) % sides;
                if old[i] != old[j] {
                    mesh.faces.push([old[i], old[j], ring[i]]);
                }
                if ring[i] != ring[j] {
                    mesh.faces.push([ring[i], old[j], ring[j]]);
                }
            }
        }
        old = ring;
    }
}

pub(super) fn build() -> Hr<Geometry> {
    let mut mesh = Geometry::new(1178, 2256, Weld::Position)?;
    add_surface(&mut mesh, &BODY, 4, Some(4 * STEPS), lathe);
    add_surface(&mut mesh, &LID, 4, Some(0), lathe);
    add_surface(&mut mesh, &HANDLE, 2, None, sweep);
    add_surface(&mut mesh, &SPOUT, 2, None, sweep);
    Ok(mesh)
}
