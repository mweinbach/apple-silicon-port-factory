// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{mesh.c,tests/mesh.c} and
// include/d3dx9mesh.h. Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev,
// 2008-2009 David Adam, 2008 Luis Busquets, 2009 Henri Verbeet for CodeWeavers,
// 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa. See LICENSE-LGPL-2.1.
//! Triangle adjacency for ID3DXBaseMesh and CPU-generated primitives.
//! Output slot 3*f+i refers to the edge from vertex i to (i+1)%3.

use super::{D3DERR_INVALIDCALL, D3DXVECTOR3, HRESULT};
use crate::types::E_OUTOFMEMORY;
use std::collections::HashMap;
use std::hash::Hash;

type Hr<T> = Result<T, HRESULT>;
const BOUNDARY: u32 = u32::MAX;

fn filled<T: Clone>(n: usize, value: T) -> Hr<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| E_OUTOFMEMORY)?;
    v.resize(n, value);
    Ok(v)
}

fn edge_count(vertices: usize, faces: &[[u32; 3]]) -> Hr<usize> {
    if vertices == 0
        || vertices > u32::MAX as usize
        || faces.is_empty()
        || faces.len() > u32::MAX as usize / 3
        || faces.iter().flatten().any(|&v| v as usize >= vertices)
    {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(faces.len() * 3)
}

fn edge(faces: &[[u32; 3]], slot: usize) -> [u32; 2] {
    let face = faces[slot / 3];
    [face[slot % 3], face[(slot + 1) % 3]]
}

/// ConvertPointRepsToAdjacency maps each index through one supplied point
/// representative. Wine adds faces to the head of the directed-edge list,
/// so for repeated entries the last mapping wins.
pub(super) fn from_representatives(reps: &[u32], faces: &[[u32; 3]]) -> Hr<Vec<u32>> {
    let count = edge_count(reps.len(), faces)?;
    let mut map = HashMap::new();
    map.try_reserve(count).map_err(|_| E_OUTOFMEMORY)?;
    for slot in 0..count {
        let [a, b] = edge(faces, slot);
        let key = [reps[a as usize], reps[b as usize]];
        if key.iter().any(|&r| r as usize >= reps.len()) {
            return Err(D3DERR_INVALIDCALL);
        }
        if a != b {
            map.insert(key, (slot / 3) as u32);
        }
    }
    let mut output = filled(count, BOUNDARY)?;
    for (slot, other) in output.iter_mut().enumerate() {
        let [a, b] = edge(faces, slot);
        if let Some(&face) = map.get(&[reps[b as usize], reps[a as usize]]) {
            *other = face;
        }
    }
    Ok(output)
}

// Open edges are linked by their slot numbers, so the common case does
// not allocate a Vec for each edge. A generated edge can be matched only
// once, and a face cannot link to itself or repeat a previous neighbor.
struct Open<K> {
    head: HashMap<K, u32>,
    next: Vec<u32>,
}

impl<K: Eq + Hash> Open<K> {
    fn new(count: usize) -> Hr<Self> {
        Ok(Self {
            head: HashMap::new(),
            next: filled(count, BOUNDARY)?,
        })
    }

    fn insert(&mut self, key: K, slot: usize) -> Hr<()> {
        self.head.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.next[slot] = self.head.insert(key, slot as u32).unwrap_or(BOUNDARY);
        Ok(())
    }

    fn take(&mut self, key: &K, accept: impl Fn(usize) -> bool) -> Option<usize> {
        let mut current = *self.head.get(key)?;
        let mut previous = BOUNDARY;
        while current != BOUNDARY {
            let slot = current as usize;
            let next = self.next[slot];
            if accept(slot) {
                if previous != BOUNDARY {
                    self.next[previous as usize] = next;
                } else if next == BOUNDARY {
                    self.head.remove(key);
                } else {
                    *self.head.get_mut(key)? = next;
                }
                return Some(slot);
            }
            previous = current;
            current = next;
        }
        None
    }
}

fn pair<K: Eq + Hash, I: IntoIterator<Item = K>>(
    faces: &[[u32; 3]],
    output: &mut [u32],
    key: impl Fn(u32, u32) -> K,
    candidates: impl Fn(K) -> I,
    matches: impl Fn(u32, u32) -> bool,
) -> Hr<()> {
    let mut open = Open::new(output.len())?;
    for slot in 0..output.len() {
        if output[slot] != BOUNDARY {
            continue;
        }
        let face = slot / 3;
        let [a, b] = edge(faces, slot);
        if a == b {
            continue;
        }
        let found = candidates(key(b, a)).into_iter().find_map(|k| {
            open.take(&k, |other| {
                let neighbor = other / 3;
                if neighbor == face || output[3 * face..3 * face + 3].contains(&(neighbor as u32)) {
                    return false;
                }
                let [c, d] = edge(faces, other);
                matches(a, d) && matches(b, c)
            })
        });
        if let Some(other) = found {
            output[slot] = (other / 3) as u32;
            output[other] = face as u32;
        } else {
            open.insert(key(a, b), slot)?;
        }
    }
    Ok(())
}

fn components(v: D3DXVECTOR3) -> [f32; 3] {
    [v.x, v.y, v.z]
}

fn exact(v: D3DXVECTOR3) -> [u32; 3] {
    // D3DX compares positions numerically. Both signs of zero are equal.
    components(v).map(|c| if c == 0.0 { 0 } else { c.to_bits() })
}

fn nearby(cell: [i64; 3]) -> impl Iterator<Item = [i64; 3]> {
    // Search the home cell first, then all cells touching its boundary.
    std::iter::once(cell).chain((0..27).filter_map(move |n| {
        if n == 13 {
            return None;
        }
        Some([
            cell[0].checked_add(n % 3 - 1)?,
            cell[1].checked_add(n / 3 % 3 - 1)?,
            cell[2].checked_add(n / 9 - 1)?,
        ])
    }))
}

/// Match only explicit vertex indices. A strip must reuse the very same
/// indices: welding coincident positions can change normals or UVs.
pub(super) fn by_index(vertices: usize, faces: &[[u32; 3]]) -> Hr<Vec<u32>> {
    let count = edge_count(vertices, faces)?;
    let mut output = filled(count, BOUNDARY)?;
    pair(
        faces,
        &mut output,
        |a, b| [a, b],
        std::iter::once,
        |a, b| a == b,
    )?;
    Ok(output)
}

pub(in crate::misc) fn adjacency(
    positions: &[D3DXVECTOR3],
    faces: &[[u32; 3]],
    epsilon: f32,
) -> Hr<Vec<u32>> {
    if !epsilon.is_finite()
        || (epsilon >= 0.0
            && positions
                .iter()
                .any(|&p| !components(p).into_iter().all(f32::is_finite)))
    {
        return Err(D3DERR_INVALIDCALL);
    }
    // Prefer explicit topology, including for coincident or collapsed
    // primitives. Negative epsilon requests index-only matching.
    let mut output = by_index(positions.len(), faces)?;
    if epsilon < 0.0 || !output.contains(&BOUNDARY) {
        return Ok(output);
    }
    let point = |i: u32| positions[i as usize];
    if epsilon == 0.0 {
        pair(
            faces,
            &mut output,
            |a, b| [exact(point(a)), exact(point(b))],
            std::iter::once,
            |_, _| true,
        )?;
    } else {
        // A point one third of the way along a directed edge must lie
        // within epsilon of its counterpart when both endpoints do.
        // Bucketing this point avoids searching every incident triangle
        // of a high-valence vertex. Test both endpoints independently:
        // distance within a tolerance is not a transitive equivalence.
        let step = f64::from(epsilon);
        let cell = |a, b| {
            let a = components(point(a)).map(f64::from);
            let b = components(point(b)).map(f64::from);
            std::array::from_fn(|i| ((2.0 * a[i] + b[i]) / (3.0 * step)).floor() as i64)
        };
        let close = |a, b| {
            let a = components(point(a)).map(f64::from);
            let b = components(point(b)).map(f64::from);
            let [x, y, z] = std::array::from_fn(|i| a[i] - b[i]);
            x * x + y * y + z * z < step * step
        };
        pair(faces, &mut output, cell, nearby, close)?;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    const U: u32 = BOUNDARY;
    const PAIR: [[u32; 3]; 2] = [[0, 1, 2], [3, 4, 5]];
    const LINKED: [u32; 6] = [U, U, 1, 0, U, U];

    fn p(x: f32, y: f32, z: f32) -> D3DXVECTOR3 {
        D3DXVECTOR3 { x, y, z }
    }

    #[test]
    fn index_only_exact_weld_and_strict_euclidean_distance() {
        // All eight pinned D3DXGenerateAdjacencyTest cases.
        let mut positions = [
            p(0., 0., 0.),
            p(1., 0., 0.),
            p(1., 1., 0.),
            p(-0., 0., 0.),
            p(1., 1., 0.),
            p(0., 1., 0.),
        ];
        let square = [positions[0], positions[1], positions[2], positions[5]];
        assert_eq!(
            adjacency(&square, &[[0, 1, 2], [0, 2, 3]], -1.).unwrap(),
            LINKED
        );
        assert_eq!(adjacency(&positions, &PAIR, -1.).unwrap(), [U; 6]);
        assert_eq!(adjacency(&positions, &PAIR, 0.).unwrap(), LINKED);
        for vertex in &mut positions[3..] {
            vertex.z = 0.25;
        }
        assert_eq!(adjacency(&positions, &PAIR, 0.25).unwrap(), [U; 6]);
        assert_eq!(adjacency(&positions, &PAIR, 0.250001).unwrap(), LINKED);
        for vertex in &mut positions[3..] {
            vertex.y += 0.25;
        }
        assert_eq!(adjacency(&positions, &PAIR, 0.353).unwrap(), [U; 6]);
        assert_eq!(adjacency(&positions, &PAIR, 0.354).unwrap(), LINKED);
        assert_eq!(
            adjacency(&square, &[[0, 1, 2], [0, 3, 2]], 0.).unwrap(),
            [U; 6]
        );
    }

    #[test]
    fn tolerance_crosses_grid_cells_and_requires_both_endpoints() {
        let mut vertices = [
            p(-2., -0.01, 0.),
            p(0., -3., 0.),
            p(2., -0.01, 0.),
            p(-2., 0.01, 0.),
            p(2., 0.01, 0.),
            p(0., 3., 0.),
        ];
        assert_eq!(adjacency(&vertices, &PAIR, 0.03).unwrap(), LINKED);
        vertices[4].y = 0.03;
        assert_eq!(adjacency(&vertices, &PAIR, 0.03).unwrap(), [U; 6]);
        assert_eq!(
            adjacency(&vertices, &PAIR, f32::NAN),
            Err(D3DERR_INVALIDCALL)
        );
        assert_eq!(
            adjacency(&vertices, &[[0, 1, 6]], 0.),
            Err(D3DERR_INVALIDCALL)
        );
    }

    #[test]
    fn explicit_point_replacements_preserve_face_and_edge_order() {
        assert_eq!(
            from_representatives(&[0, 1, 2, 1, 4, 2], &PAIR).unwrap(),
            [U, 1, U, U, U, 0]
        );
        assert_eq!(
            from_representatives(&[0, 1, 2, 0, 2, 5], &PAIR).unwrap(),
            LINKED
        );
        assert_eq!(
            from_representatives(&[0, 1, 2, 3, 1, 0], &PAIR).unwrap(),
            [1, U, U, U, 0, U]
        );
        assert_eq!(
            from_representatives(&[0, 1, 2, 3, 4, 5], &PAIR).unwrap(),
            [U; 6]
        );
        assert_eq!(
            from_representatives(&[0, 1, 2, 3], &[[0, 1, 2], [3, 3, 3]]).unwrap(),
            [U; 6]
        );
        let faces = [[0, 1, 2], [9, 10, 11], [6, 7, 8], [3, 4, 5]];
        let reps = [0, 1, 2, 3, 4, 5, 1, 4, 3, 1, 3, 2];
        assert_eq!(
            from_representatives(&reps, &faces).unwrap(),
            [U, 1, U, 2, U, 0, U, 3, 1, 2, U, U]
        );
        assert_eq!(
            from_representatives(&[0, 1, 2, 0, 9, 5], &PAIR),
            Err(D3DERR_INVALIDCALL)
        );
    }

    #[test]
    fn generated_adjacency_is_reciprocal_and_does_not_repeat_a_neighbor() {
        let points = [p(0., 0., 0.), p(1., 0., 0.), p(0., 1., 0.), p(0., 2., 0.)];
        let faces = [[0, 1, 2], [2, 1, 0], [1, 0, 3]];
        let neighbors = adjacency(&points, &faces, 0.).unwrap();
        for (i, links) in neighbors.chunks_exact(3).enumerate() {
            for (j, &other) in links.iter().enumerate() {
                if other == U {
                    continue;
                }
                assert_ne!(i, other as usize);
                assert!(!links[..j].contains(&other));
                let at = 3 * other as usize;
                assert!(neighbors[at..at + 3].contains(&(i as u32)));
            }
        }
    }
}
