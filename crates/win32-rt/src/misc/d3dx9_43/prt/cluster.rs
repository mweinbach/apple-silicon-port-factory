// SPDX-License-Identifier: LGPL-2.1-or-later
// ABI from Wine 12.0-rc2 include/d3dx9mesh.h (C) 2009 David Adam,
// 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! Group PRT clusters by common faces to reduce repeated draw work. A
//! crossing face appears in every affected supercluster. Only the member
//! vertices in each copy receive a valid local cluster index.
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxshprtcompsupercluster>
//! <https://learn.microsoft.com/windows/win32/direct3d9/d3dxshprtcompsplitmeshsc>

use super::super::{
    blob,
    image::D3DXERR_INVALIDDATA,
    mesh_cpu::{read_triangles, Mesh, BASE_LOCK_INDEX},
};
use super::*;
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};

const MAX_ITEMS: usize = 1 << 20;
type Face = [u32; 3];
type Info = [u32; 6];
type Out = *mut This;

fn count(n: u32) -> PrtResult<usize> {
    if n == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    if n as usize > MAX_ITEMS {
        return Err(E_OUTOFMEMORY);
    }
    Ok(n as usize)
}

unsafe fn labels(input: *const u32, n: usize, limit: usize) -> PrtResult<Vec<u32>> {
    checked_range(input, n, false)?;
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        let value = input.add(i).read_unaligned();
        if value as usize >= limit {
            return Err(D3DXERR_INVALIDDATA);
        }
        ids.push(value);
    }
    Ok(ids)
}

fn disjoint(ranges: &[(usize, usize)]) -> PrtResult {
    for (i, &(p, bytes)) in ranges.iter().enumerate() {
        checked_range(p as *const u8, bytes, true)?;
        let end = p.checked_add(bytes).ok_or(D3DERR_INVALIDCALL)?;
        if ranges[..i].iter().any(|&(q, n)| q < end && p < q + n) {
            return Err(D3DERR_INVALIDCALL);
        }
    }
    Ok(())
}

fn unique(face: Face) -> impl Iterator<Item = u32> {
    face.into_iter()
        .enumerate()
        .filter(move |(i, id)| !face[..*i].contains(id))
        .map(|(_, id)| id)
}

fn partition(ids: &[u32], faces: &[Face], limit: usize, classes: usize) -> (Vec<u32>, u32) {
    let mut incident = vec![Vec::new(); classes];
    for (i, face) in faces.iter().enumerate() {
        for id in unique(face.map(|v| ids[v as usize])) {
            incident[id as usize].push(i);
        }
    }
    // Start with a cluster covering many faces. Subsequent choices maximize
    // overlap with faces already in this draw call. Ties use the smaller ID.
    let mut remaining: BTreeSet<_> = incident
        .iter()
        .enumerate()
        .map(|(id, fs)| (Reverse(fs.len()), id))
        .collect();
    let mut assigned = vec![u32::MAX; classes];
    let mut visited = vec![u32::MAX; faces.len()];
    let mut scores = vec![(u32::MAX, 0usize); classes];
    let mut groups = 0;
    while !remaining.is_empty() {
        let mut heap = BinaryHeap::<(usize, Reverse<usize>)>::new();
        for _ in 0..limit {
            let next = loop {
                match heap.pop() {
                    Some((_, Reverse(id))) if assigned[id] == u32::MAX => break Some(id),
                    Some(_) => continue,
                    None => break remaining.first().map(|pair| pair.1),
                }
            };
            let Some(id) = next else {
                break;
            };
            assigned[id] = groups;
            remaining.remove(&(Reverse(incident[id].len()), id));
            for &f in &incident[id] {
                if visited[f] == groups {
                    continue;
                }
                visited[f] = groups;
                for other in unique(faces[f].map(|i| ids[i as usize])) {
                    let other = other as usize;
                    if assigned[other] != u32::MAX {
                        continue;
                    }
                    if scores[other].0 != groups {
                        scores[other] = (groups, 0);
                    }
                    scores[other].1 += 1;
                    heap.push((scores[other].1, Reverse(other)));
                }
            }
        }
        groups += 1;
    }
    (assigned, groups)
}

pub unsafe extern "win64" fn D3DXSHPRTCompSuperCluster(
    cluster_ids: *const u32,
    scene: This,
    max_clusters: u32,
    cluster_count: u32,
    group_ids: *mut u32,
    group_count: *mut u32,
) -> HRESULT {
    run(|| {
        let classes = count(cluster_count)?;
        if max_clusters == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let ranges = [(group_ids as usize, classes * 4), (group_count as usize, 4)];
        disjoint(&ranges)?;
        let mesh = Mesh(scene);
        let n = mesh.get(5)?;
        let nf = mesh.get(4)?;
        count(nf)?;
        let ids = labels(cluster_ids, count(n)?, classes)?;
        let wide = mesh.get(9)? & 1 != 0;
        let faces = mesh.with_buffer(BASE_LOCK_INDEX, 0x10, |p| {
            read_triangles(p.cast(), nf, n, wide)
        })?;
        let (groups, total) = partition(&ids, &faces, max_clusters as usize, classes);
        disjoint(&ranges)?;
        for (i, id) in groups.into_iter().enumerate() {
            group_ids.add(i).write_unaligned(id);
        }
        group_count.write_unaligned(total);
        Ok(())
    })
}
#[derive(Default)]
struct Split {
    indices: Vec<u8>,
    remap: Vec<u8>,
    vertices: Vec<u8>,
    sorted: Vec<u32>,
    groups: Vec<Info>,
}
impl Split {
    fn new(
        ids: &[u32],
        assignment: &[u32],
        ng: usize,
        faces: &[Face],
        wide: bool,
    ) -> PrtResult<Self> {
        let mut result = Self::default();
        let mut clusters = vec![Vec::new(); ng];
        let mut local = vec![0u32; assignment.len()];
        for (cluster, &group) in assignment.iter().enumerate() {
            let list = &mut clusters[group as usize];
            local[cluster] = list.len() as u32;
            list.push(cluster as u32);
        }
        let mut incident = vec![Vec::new(); ng];
        for (f, face) in faces.iter().enumerate() {
            for group in unique(face.map(|v| assignment[ids[v as usize] as usize])) {
                incident[group as usize].push(f);
            }
        }
        for (group, cluster_list) in clusters.into_iter().enumerate() {
            let vert_start = result.vertices.len() as u32 / 12;
            let face_start = result.remap.len() as u32 / 4;
            let cluster_start = result.sorted.len() as u32;
            result.sorted.extend_from_slice(&cluster_list);
            let mut seen = HashMap::new();
            for &f in &incident[group] {
                result.remap.extend((f as u32).to_le_bytes());
                for v in faces[f] {
                    let remapped = *seen.entry(v).or_insert_with(|| {
                        let id = ids[v as usize] as usize;
                        let valid = assignment[id] as usize == group;
                        let sub = if valid { local[id] } else { 0 };
                        let index = result.vertices.len() as u32 / 12;
                        // Win64 D3DXSHPRTSPLITMESHVERTDATA has a status
                        // byte followed by three bytes of alignment padding.
                        result.vertices.extend(v.to_le_bytes());
                        result.vertices.extend(sub.to_le_bytes());
                        result.vertices.extend((valid as u32).to_le_bytes());
                        index
                    });
                    if wide {
                        result.indices.extend(remapped.to_le_bytes());
                    } else {
                        result.indices.extend(
                            u16::try_from(remapped)
                                .map_err(|_| D3DXERR_INVALIDDATA)?
                                .to_le_bytes(),
                        );
                    }
                }
            }
            result.groups.push([
                vert_start,
                seen.len() as u32,
                face_start,
                incident[group].len() as u32,
                cluster_start,
                cluster_list.len() as u32,
            ]);
        }
        Ok(result)
    }
}

pub unsafe extern "win64" fn D3DXSHPRTCompSplitMeshSC(
    cluster_ids: *const u32,
    vertex_count: u32,
    cluster_count: u32,
    group_ids: *const u32,
    group_count: u32,
    indices: *const c_void,
    input_wide: BOOL,
    face_count: u32,
    index_out: Out,
    index_length: *mut u32,
    output_wide: BOOL,
    remap: Out,
    vertex_data: Out,
    vertex_length: *mut u32,
    sorted: *mut u32,
    info: *mut Info,
) -> HRESULT {
    run(|| {
        let classes = count(cluster_count)?;
        let groups = count(group_count)?;
        count(face_count)?;
        if groups > classes {
            return Err(D3DERR_INVALIDCALL);
        }
        disjoint(&[
            (index_out as usize, 8),
            (index_length as usize, 4),
            (remap as usize, 8),
            (vertex_data as usize, 8),
            (vertex_length as usize, 4),
            (sorted as usize, 4 * classes),
            (info as usize, 24 * groups),
        ])?;
        let ids = labels(cluster_ids, count(vertex_count)?, classes)?;
        let assignments = labels(group_ids, classes, groups)?;
        let faces = read_triangles(indices, face_count, vertex_count, input_wide != 0)?;
        let split = Split::new(&ids, &assignments, groups, &faces, output_wide != 0)?;
        if split.groups.iter().any(|g| g[5] == 0) {
            return Err(D3DERR_INVALIDCALL);
        }
        for (i, id) in split.sorted.into_iter().enumerate() {
            sorted.add(i).write_unaligned(id);
        }
        for (i, g) in split.groups.into_iter().enumerate() {
            info.add(i).write_unaligned(g);
        }
        index_length.write_unaligned(split.remap.len() as u32 / 4 * 3);
        vertex_length.write_unaligned(split.vertices.len() as u32 / 12);
        index_out.write_unaligned(blob::new(split.indices));
        remap.write_unaligned(blob::new(split.remap));
        vertex_data.write_unaligned(blob::new(split.vertices));
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn greedy_partition_favors_overlapping_faces_and_split_marks_foreign_vertices() {
        let ids = [0, 1, 1, 2, 2, 2];
        let faces = [[0, 1, 2], [1, 2, 3], [3, 4, 5]];
        let (assignment, n) = partition(&ids, &faces, 2, 3);
        assert_eq!(n, 2);
        assert_eq!(assignment, [0, 0, 1]);
        let data = Split::new(&ids, &assignment, 2, &faces, false).unwrap();
        assert_eq!(data.groups, [[0, 4, 0, 2, 0, 2], [4, 5, 2, 2, 2, 1]]);
        assert_eq!(data.sorted, [0, 1, 2]);
        assert_eq!(
            data.remap,
            [0u32, 1, 1, 2]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            data.indices,
            [0u16, 1, 2, 1, 2, 3, 4, 5, 6, 6, 7, 8]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            data.vertices
                .chunks_exact(12)
                .map(|v| v[8])
                .collect::<Vec<_>>(),
            [1, 1, 1, 0, 0, 0, 1, 1, 1]
        );
    }
    #[test]
    fn malformed_cluster_ids_and_aliases_do_not_publish() {
        unsafe {
            let mut ptrs = [1usize as This; 3];
            let mut counts = [9; 4];
            let mut groups = [[0u32; 6]; 2];
            let hr = D3DXSHPRTCompSplitMeshSC(
                [0, 1, 2].as_ptr(),
                3,
                2,
                [0, 1].as_ptr(),
                2,
                [0u16, 1, 2].as_ptr().cast(),
                0,
                1,
                &mut ptrs[0],
                &mut counts[0],
                1,
                &mut ptrs[1],
                &mut ptrs[2],
                &mut counts[1],
                counts.as_mut_ptr().add(2),
                groups.as_mut_ptr(),
            );
            assert_eq!(hr, D3DXERR_INVALIDDATA);
            assert_eq!(counts, [9; 4]);
            assert_eq!(ptrs, [1usize as This; 3]);
            assert!(disjoint(&[
                (counts.as_ptr() as usize, 8),
                (counts.as_ptr().add(1) as usize, 4)
            ])
            .is_err());
        }
    }
}
