// SPDX-License-Identifier: LGPL-2.1-or-later
//! Point representatives for ID3DX10Mesh::GenerateAdjacencyAndPointReps.
//! Microsoft Learn specifies a strict distance threshold. The conventions
//! for isolated vertices, same-face exclusions and descending X at positive
//! tolerances follow Microsoft DirectXMesh's DirectXMeshAdjacency.cpp.
//! This implementation indexes representatives in bounded spatial buckets.

use super::{storage, Hr, Point, E_INVALIDARG, E_OUTOFMEMORY, LIMIT};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::mem::size_of_val;
use std::ops::RangeInclusive;

const NONE: u32 = u32::MAX;

fn empty(count: usize) -> Hr<Vec<u32>> {
    let mut out = storage(count)?;
    out.resize(count, NONE);
    Ok(out)
}

// At zero tolerance use normalized float bits. With a positive tolerance
// split each axis into cells one epsilon wide. Above 2^32 cell widths even
// consecutive f32 values are farther apart than epsilon, so exact keys also
// avoid a saturating integer conversion for huge coordinates.
const EXACT: i64 = 1 << 40;
fn cell(value: f32, epsilon: f64) -> i64 {
    if epsilon != 0.0 {
        let scaled = f64::from(value) / epsilon;
        if scaled.abs() <= f64::from(u32::MAX) {
            return scaled.floor() as i64;
        }
    }
    EXACT
        + if value == 0.0 {
            0
        } else {
            i64::from(value.to_bits())
        }
}

fn nearby(key: i64) -> RangeInclusive<i64> {
    if key >= EXACT {
        key..=key
    } else {
        key - 1..=key + 1
    }
}

fn close(a: Point, b: Point, squared: f64) -> bool {
    if squared == 0.0 {
        return a.x == b.x && a.y == b.y && a.z == b.z;
    }
    // Compare in f64 so both large and subnormal finite tolerances work.
    let dx = f64::from(a.x) - f64::from(b.x);
    let dy = f64::from(a.y) - f64::from(b.y);
    let dz = f64::from(a.z) - f64::from(b.z);
    dx * dx + dy * dy + dz * dz < squared
}

fn bucket(key: [i64; 3], count: usize) -> usize {
    let mut hash = DefaultHasher::new();
    key.hash(&mut hash);
    hash.finish() as usize % count
}

/// Only representatives enter the index. A vertex that is within epsilon
/// of an already welded vertex cannot transitively extend the same group.
pub(super) fn generate(positions: &[Point], faces: &[[u32; 3]], epsilon: f32) -> Hr<Vec<u32>> {
    if size_of_val(positions) > LIMIT || size_of_val(faces) > LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    let n = positions.len();
    if n == 0
        || !epsilon.is_finite()
        || epsilon < 0.0
        || positions
            .iter()
            .any(|p| !p.x.is_finite() || !p.y.is_finite() || !p.z.is_finite())
    {
        return Err(E_INVALIDARG);
    }
    let mut first = empty(n)?;
    let mut previous = empty(3 * faces.len())?;
    for (slot, &v) in faces.iter().flatten().enumerate() {
        let incident = first.get_mut(v as usize).ok_or(E_INVALIDARG)?;
        previous[slot] = *incident;
        *incident = slot as u32;
    }
    let epsilon = f64::from(epsilon);
    let squared = epsilon * epsilon;
    let mut order = storage(n)?;
    order.extend(0..n as u32);
    if epsilon != 0.0 {
        // Keep equal-X ties deterministic in original vertex order.
        order.sort_unstable_by(|&a, &b| {
            positions[b as usize]
                .x
                .partial_cmp(&positions[a as usize].x)
                .unwrap()
                .then(a.cmp(&b))
        });
    }

    let mut result = empty(n)?;
    let mut excluded = empty(n)?;
    let mut last = empty(n)?;
    let mut next = empty(n)?;
    // Bound the cost of pathologically crowded buckets or hash collisions.
    // The ordinary search visits up to 27 neighboring cells per vertex.
    let mut budget = 128 * n + 12 * faces.len();
    for (rank, &v) in order.iter().enumerate() {
        // Mark all vertices on a common face once. The current vertex ID
        // acts as a stamp, avoiding a full-array clear after every vertex.
        let mut slot = first[v as usize];
        while slot != NONE {
            for other in faces[slot as usize / 3] {
                excluded[other as usize] = v;
            }
            slot = previous[slot as usize];
        }
        let p = positions[v as usize];
        let key = [p.x, p.y, p.z].map(|axis| cell(axis, epsilon));
        let mut best = NONE;
        for x in nearby(key[0]) {
            for y in nearby(key[1]) {
                for z in nearby(key[2]) {
                    let tail = last[bucket([x, y, z], n)];
                    if tail == NONE {
                        continue;
                    }
                    let mut candidate = next[tail as usize];
                    while candidate < best {
                        budget = budget.checked_sub(1).ok_or(E_OUTOFMEMORY)?;
                        let root = order[candidate as usize] as usize;
                        if excluded[root] != v && close(p, positions[root], squared) {
                            best = candidate;
                            break;
                        }
                        if candidate == tail {
                            break;
                        }
                        candidate = next[candidate as usize];
                    }
                }
            }
        }
        if best == NONE {
            // Keep one circular list per bucket. Exact positions prefer
            // the latest eligible representative (prepend). Otherwise
            // visit candidates in descending X order (append), stopping
            // as soon as they cannot improve the best rank.
            let tail = &mut last[bucket(key, n)];
            if *tail == NONE {
                next[rank] = rank as u32;
                *tail = rank as u32;
            } else {
                next[rank] = next[*tail as usize];
                next[*tail as usize] = rank as u32;
                if epsilon != 0.0 {
                    *tail = rank as u32;
                }
            }
            result[v as usize] = v;
        } else {
            result[v as usize] = order[best as usize];
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f32, y: f32, z: f32) -> Point {
        Point { x, y, z }
    }

    #[test]
    fn exact_seam_unpaired_and_unused_vertices_share_representatives() {
        let xyz = [
            p(0., 0., 0.),
            p(1., 0., 0.),
            p(0., 1., 0.),
            p(1., 0., -0.),
            p(-0., 0., 0.),
            p(1., -1., 0.),
            p(0., 1., 0.),
            p(0., 4., 0.),
            p(0., 5., 0.),
            p(1., -1., 0.),
            p(9., 9., 9.),
        ];
        let faces = [[0, 1, 2], [3, 4, 5], [6, 7, 8]];
        assert_eq!(
            generate(&xyz, &faces, -0.).unwrap(),
            [0, 1, 2, 1, 0, 5, 2, 7, 8, 5, 10]
        );
    }

    #[test]
    fn matching_never_uses_a_direct_neighbor_as_the_representative() {
        let xyz = [p(0., 0., 0.), p(0., 0., 0.), p(1., 0., 0.), p(0., 0., 0.)];
        let faces = [[0, 1, 2]];
        assert_eq!(generate(&xyz, &faces, 0.).unwrap(), [0, 1, 2, 1]);
        assert_eq!(generate(&xyz, &faces, 0.01).unwrap(), [0, 1, 2, 0]);
    }

    #[test]
    fn threshold_is_euclidean_strict_and_nontransitive() {
        let chain = [p(0., 0., 0.), p(0.75, 0., 0.), p(1.5, 0., 0.)];
        assert_eq!(generate(&chain, &[], 1.).unwrap(), [0, 2, 2]);
        assert_eq!(generate(&chain, &[], 0.75).unwrap(), [0, 1, 2]);
        let diagonal = [p(0., 0., 0.), p(3., 0., 4.)];
        assert_eq!(generate(&diagonal, &[], 5.).unwrap(), [0, 1]);
        assert_eq!(generate(&diagonal, &[], 5.001).unwrap(), [1, 1]);
        let crossing = [p(-0.02, 0.01, 0.02), p(0.02, -0.01, -0.02)];
        assert_eq!(generate(&crossing, &[], 0.1).unwrap(), [1, 1]);
    }

    #[test]
    fn finite_scales_and_invalid_inputs() {
        let tiny = f32::from_bits(1);
        let large = f32::MAX;
        let xyz = [p(large, 0., 0.), p(large, tiny, 0.), p(-large, 0., 0.)];
        assert_eq!(generate(&xyz, &[], tiny).unwrap(), [0, 1, 2]);
        assert_eq!(generate(&xyz, &[], tiny * 2.).unwrap(), [0, 0, 2]);
        assert_eq!(generate(&xyz, &[], large).unwrap(), [0, 0, 2]);
        for invalid in [f32::NAN, f32::INFINITY, -1.] {
            assert_eq!(generate(&xyz, &[], invalid), Err(E_INVALIDARG));
        }
        assert_eq!(generate(&[], &[], 0.), Err(E_INVALIDARG));
        assert_eq!(generate(&xyz, &[[1, 2, 3]], 0.), Err(E_INVALIDARG));
        assert_eq!(generate(&xyz, &[[1, NONE, 2]], 1.), Err(E_INVALIDARG));
        assert_eq!(generate(&[p(0., f32::NAN, 0.)], &[], 0.), Err(E_INVALIDARG));
    }
}
