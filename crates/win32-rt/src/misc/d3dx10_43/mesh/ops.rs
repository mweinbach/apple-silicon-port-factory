// SPDX-License-Identifier: LGPL-2.1-or-later
//! Mesh operations using the same indexed triangle utilities as D3DX9.
//! Published CPU buffers are replaced together, after all validation and
//! all potentially failing allocations have completed.

use super::*;
use crate::misc::d3dx9_43::{adjacency, math};

fn triples(flat: &[u32]) -> Hr<Vec<[u32; 3]>> {
    let mut out = storage(flat.len() / 3)?;
    for t in flat.chunks_exact(3) {
        out.push([t[0], t[1], t[2]]);
    }
    Ok(out)
}

fn neighbors(state: &State, count: u32) -> Hr<Vec<[u32; 3]>> {
    let raw = read_words(&state.adjacency, 3 * count as usize)?;
    if raw.iter().any(|&v| v != u32::MAX && v >= count) {
        return Err(E_INVALIDARG);
    }
    triples(&raw)
}

pub(super) unsafe extern "win64" fn generate(this: Object, epsilon: f32) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let mut state = lock(&mesh.state);
        if state.adjacency.as_ref().is_some_and(Buffer::mapped)
            || state.reps.as_ref().is_some_and(Buffer::mapped)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        if !epsilon.is_finite() || epsilon < 0.0 {
            return Err(E_INVALIDARG);
        }
        let positions = state.points(&mesh.layout)?;
        let mut faces = state.faces(mesh.faces)?;
        let points = reps::generate(&positions, &faces, epsilon)?;
        // Pair only edges that use the same representatives. Within a
        // tolerance, proximity is not transitive.
        for i in faces.iter_mut().flatten() {
            *i = points[*i as usize];
        }
        let links = adjacency::adjacency(&positions, &faces, -1.0)?;
        let adjacency = Buffer::new(words(&links)?)?;
        let reps = Buffer::new(words(&points)?)?;
        state.adjacency = Some(adjacency);
        state.reps = Some(reps);
        Ok(())
    })
}
crate::win64_bridge!(fn generate(Object,f32)->HRESULT);

pub(super) unsafe extern "win64" fn geometry(this: Object) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let mut state = lock(&mesh.state);
        if state.flags & GS != 0 {
            return Err(E_INVALIDARG);
        }
        length(mesh.faces, state.index_size() * 6)?;
        let faces = state.faces(mesh.faces)?;
        let adj = neighbors(&state, mesh.faces)?;
        let points = if state.reps.is_some() {
            read_words(&state.reps, state.vertices as usize)?
        } else {
            mesh_object::point_reps(&faces, &adj, state.vertices)?
        };
        if points.iter().any(|&p| p >= state.vertices) {
            return Err(E_INVALIDARG);
        }
        let mut expanded = storage(mesh.faces as usize * 2)?;
        for (face, tri) in faces.iter().enumerate() {
            let mut opposite = [0; 3];
            for i in 0..3 {
                let neighbor = adj[face][i];
                opposite[i] = if neighbor == u32::MAX {
                    // Repeat this face's opposite vertex on boundary edges.
                    tri[(i + 2) % 3]
                } else {
                    let other = neighbor as usize;
                    if other == face {
                        return Err(E_INVALIDARG);
                    }
                    let mate = faces[other];
                    let edge = (0..3)
                        .find(|&edge| {
                            adj[other][edge] == face as u32
                                && points[mate[edge] as usize] == points[tri[(i + 1) % 3] as usize]
                                && points[mate[(edge + 1) % 3] as usize] == points[tri[i] as usize]
                        })
                        .ok_or(E_INVALIDARG)?;
                    mate[(edge + 2) % 3]
                };
            }
            expanded.push([tri[0], opposite[0], tri[1]]);
            expanded.push([opposite[1], tri[2], opposite[2]]);
        }
        let raw = mesh_object::index_bytes(&expanded, state.flags)?;
        state.indices = Some(Buffer::new(raw)?);
        state.flags |= GS;
        Ok(())
    })
}

fn optional(buffer: &Option<Buffer>) -> Hr<Option<Buffer>> {
    buffer.as_ref().map(|b| Buffer::new(b.bytes()?)).transpose()
}

fn streams(data: Vec<Vec<u8>>) -> Hr<Vec<Option<Buffer>>> {
    data.into_iter().map(|v| Buffer::new(v).map(Some)).collect()
}

pub(super) unsafe extern "win64" fn duplicate(
    this: Object,
    flags: u32,
    position: *const u8,
    input: *const c_void,
    count: u32,
    out: *mut Object,
) -> HRESULT {
    run(|| {
        output(this, out)?;
        out.write_unaligned(null_mut());
        let mesh = object(this)?;
        let layout = if input.is_null() && count == 0 && position.is_null() {
            mesh.layout.clone()
        } else {
            Arc::new(Layout::parse(input, count, position)?)
        };
        let state = lock(&mesh.state);
        Mesh::validate(&layout, state.vertices, mesh.faces, flags)?;
        let data = state.vertex_data()?;
        let vertices = if Arc::ptr_eq(&layout, &mesh.layout) {
            data
        } else {
            layout.convert(&mesh.layout, &data, state.vertices)?
        };
        let indices = mesh_object::index_bytes(&state.faces(mesh.faces)?, flags)?;
        let duplicate = State {
            vertices: state.vertices,
            flags,
            streams: streams(vertices)?,
            indices: Some(Buffer::new(indices)?),
            attributes: optional(&state.attributes)?,
            table: copy(&state.table)?,
            adjacency: optional(&state.adjacency)?,
            reps: optional(&state.reps)?,
        };
        drop(state);
        publish(
            Mesh {
                faces: mesh.faces,
                layout,
                state: Mutex::new(duplicate),
                committed: Mutex::new(None),
                device: mesh.device.clone(),
            },
            out,
        )
    })
}

const COMPACT: u32 = 0x0100_0000;
const SORT: u32 = 0x0200_0000;
const CACHE: u32 = 0x0400_0000;
const STRIP: u32 = 0x0800_0000;
const IGNORE_VERTICES: u32 = 0x1000_0000;
const DO_NOT_SPLIT: u32 = 0x2000_0000;
const DEVICE_INDEPENDENT: u32 = 0x0040_0000;
const OPTIMIZE: u32 = COMPACT | SORT | CACHE | STRIP;
const ALLOWED: u32 = OPTIMIZE | IGNORE_VERTICES | DO_NOT_SPLIT | DEVICE_INDEPENDENT;

fn reorder_streams(state: &State, layout: &Layout, order: &[u32]) -> Hr<Vec<Option<Buffer>>> {
    let mut result = storage(state.streams.len())?;
    for (stream, &stride) in state.streams.iter().zip(&layout.strides) {
        let stride = stride as usize;
        let src = bytes(stream)?;
        let mut dst = storage(length(order.len() as u32, stride)?)?;
        for &vertex in order {
            let i = vertex as usize * stride;
            dst.extend_from_slice(src.get(i..i + stride).ok_or(E_INVALIDARG)?);
        }
        result.push(Some(Buffer::new(dst)?));
    }
    Ok(result)
}

// A point class may have no shared edge and may lose its original
// representative during compaction. Prefer the old representative when it
// survives, otherwise select the first retained member of each class.
fn remapped_reps(state: &State, order: &[u32]) -> Hr<Option<Buffer>> {
    if state.reps.is_none() {
        return Ok(None);
    }
    let old = read_words(&state.reps, state.vertices as usize)?;
    if old.iter().any(|&p| p >= state.vertices) {
        return Err(E_INVALIDARG);
    }
    let mut forward = storage(old.len())?;
    forward.resize(old.len(), u32::MAX);
    for (new, &original) in order.iter().enumerate() {
        let class = old[original as usize] as usize;
        if forward[class] == u32::MAX || original as usize == class {
            forward[class] = new as u32;
        }
    }
    let mut result = storage(order.len())?;
    for &original in order {
        result.push(forward[old[original as usize] as usize]);
    }
    Ok(Some(Buffer::new(words(&result)?)?))
}

pub(super) unsafe extern "win64" fn optimize(
    this: Object,
    flags: u32,
    face_remap: *mut u32,
    vertex_remap: *mut Object,
) -> HRESULT {
    run(|| {
        let mesh = object(this)?;
        let n = mesh.faces as usize;
        outputs(
            this,
            &[(face_remap as usize, n * 4), (vertex_remap as usize, 8)],
        )?;
        if flags & !ALLOWED != 0
            || flags & OPTIMIZE == 0
            || flags & (CACHE | STRIP) == CACHE | STRIP
        {
            return Err(E_INVALIDARG);
        }
        let mut state = lock(&mesh.state);
        if state.flags & GS != 0 {
            log::warn!("ID3DX10Mesh::Optimize requires an ordinary triangle list before GenerateGSAdjacency");
            return Err(E_NOTIMPL);
        }
        if state.reps.as_ref().is_some_and(Buffer::mapped) {
            return Err(D3DERR_INVALIDCALL);
        }
        let adj = if state.adjacency.is_some() {
            neighbors(&state, mesh.faces)?
        } else if flags & STRIP != 0 {
            return Err(E_INVALIDARG);
        } else {
            Vec::new()
        };
        let old = state.faces(mesh.faces)?;
        let attrs = state.attributes(mesh.faces)?;
        let order = mesh_object::face_permutation(flags, &old, state.vertices, &attrs, &adj)?;
        let mut triangles = storage(n)?;
        let mut sorted = storage(n)?;
        for &i in &order {
            triangles.push(old[i as usize]);
            sorted.push(attrs[i as usize]);
        }
        let vertices =
            mesh_object::vertex_permutation(flags, &mut triangles, state.vertices, &sorted)?;
        let count = vertices.len() as u32;
        Mesh::validate(&mesh.layout, count, mesh.faces, state.flags)?;
        let reps = remapped_reps(&state, &vertices)?;
        let adjacency = if adj.is_empty() {
            None
        } else {
            let mut inverse = storage(n)?;
            inverse.resize(n, 0);
            for (i, &face) in order.iter().enumerate() {
                inverse[face as usize] = i as u32;
            }
            let mut mapped = storage(n)?;
            for &face in &order {
                mapped.push(adj[face as usize].map(|v| {
                    if v == u32::MAX {
                        v
                    } else {
                        inverse[v as usize]
                    }
                }));
            }
            Some(Buffer::new(words(mapped.as_flattened())?)?)
        };
        let new = State {
            vertices: count,
            flags: state.flags,
            streams: reorder_streams(&state, &mesh.layout, &vertices)?,
            indices: Some(Buffer::new(mesh_object::index_bytes(
                &triangles,
                state.flags,
            )?)?),
            attributes: Some(Buffer::new(words(&sorted)?)?),
            table: mesh_object::ranges(&triangles, &sorted)?,
            adjacency,
            reps,
        };
        if !vertex_remap.is_null() {
            vertex_remap.write_unaligned(crate::d3d12::blob::new(words(&vertices)?));
        }
        if !face_remap.is_null() {
            for (i, &face) in order.iter().enumerate() {
                face_remap.add(i).write_unaligned(face);
            }
        }
        *state = new;
        Ok(())
    })
}

#[derive(Clone, Copy)]
struct Hit {
    index: u32,
    u: f32,
    v: f32,
    dist: f32,
}

struct Results {
    count: *mut u32,
    face: *mut u32,
    u: *mut f32,
    v: *mut f32,
    dist: *mut f32,
    all: *mut Object,
}

unsafe fn trace(
    this: Object,
    subset: Option<u32>,
    position: *const Point,
    direction: *const Point,
    out: Results,
) -> Hr {
    let mesh = object(this)?;
    check(position, 1, false)?;
    check(direction, 1, false)?;
    if out.count.is_null() {
        return Err(E_POINTER);
    }
    outputs(
        this,
        &[
            (out.count as usize, 4),
            (out.face as usize, 4),
            (out.u as usize, 4),
            (out.v as usize, 4),
            (out.dist as usize, 4),
            (out.all as usize, 8),
        ],
    )?;
    let origin = position.read_unaligned();
    let ray = direction.read_unaligned();
    if ![origin.x, origin.y, origin.z, ray.x, ray.y, ray.z]
        .into_iter()
        .all(f32::is_finite)
    {
        return Err(E_INVALIDARG);
    }
    let (points, faces, attrs) = {
        let state = lock(&mesh.state);
        let attrs = subset.map(|_| state.attributes(mesh.faces)).transpose()?;
        (state.points(&mesh.layout)?, state.faces(mesh.faces)?, attrs)
    };
    let mut hits = 0u32;
    let mut closest = None::<Hit>;
    let mut results = Vec::new();
    for (face, &tri) in faces.iter().enumerate() {
        if let (Some(id), Some(attrs)) = (subset, attrs.as_ref()) {
            if attrs[face] != id {
                continue;
            }
        }
        let [a, b, c] = tri.map(|p| points[p as usize]);
        let mut hit = Hit {
            index: face as u32,
            u: 0.,
            v: 0.,
            dist: 0.,
        };
        if math::intersect_tri(
            &a,
            &b,
            &c,
            &origin,
            &ray,
            &mut hit.u,
            &mut hit.v,
            &mut hit.dist,
        ) == 0
        {
            continue;
        }
        hits += 1;
        if closest.is_none_or(|old| hit.dist < old.dist) {
            closest = Some(hit);
        }
        if !out.all.is_null() {
            if results.len() > LIMIT - 16 {
                return Err(E_OUTOFMEMORY);
            }
            results.try_reserve(16).map_err(|_| E_OUTOFMEMORY)?;
            results.extend_from_slice(&hit.index.to_le_bytes());
            for value in [hit.u, hit.v, hit.dist] {
                results.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    if !out.all.is_null() {
        out.all.write_unaligned(if hits > 0 {
            crate::d3d12::blob::new(results)
        } else {
            null_mut()
        });
    }
    out.count.write_unaligned(hits);
    if let Some(hit) = closest {
        if !out.face.is_null() {
            out.face.write_unaligned(hit.index);
        }
        for (p, v) in [(out.u, hit.u), (out.v, hit.v), (out.dist, hit.dist)] {
            if !p.is_null() {
                p.write_unaligned(v);
            }
        }
    }
    Ok(())
}

pub(super) unsafe extern "win64" fn intersect(
    this: Object,
    origin: *const Point,
    ray: *const Point,
    count: *mut u32,
    face: *mut u32,
    u: *mut f32,
    v: *mut f32,
    dist: *mut f32,
    all: *mut Object,
) -> HRESULT {
    run(|| {
        trace(
            this,
            None,
            origin,
            ray,
            Results {
                count,
                face,
                u,
                v,
                dist,
                all,
            },
        )
    })
}

pub(super) unsafe extern "win64" fn intersect_subset(
    this: Object,
    id: u32,
    origin: *const Point,
    ray: *const Point,
    count: *mut u32,
    face: *mut u32,
    u: *mut f32,
    v: *mut f32,
    dist: *mut f32,
    all: *mut Object,
) -> HRESULT {
    run(|| {
        trace(
            this,
            Some(id),
            origin,
            ray,
            Results {
                count,
                face,
                u,
                v,
                dist,
                all,
            },
        )
    })
}
