// SPDX-License-Identifier: LGPL-2.1-or-later
// Interface layout and flags from Wine 12.0-rc2 include/d3dx9mesh.h.
// Copyright (C) 2009 David Adam, 2010 Tony Wasserka. See LICENSE-LGPL-2.1.
//! <https://learn.microsoft.com/previous-versions/bb172862(v=vs.85)>
//! <https://learn.microsoft.com/windows/win32/direct3d9/mesh-support-in-d3dx>
//! An endpoint contraction removes exactly one vertex. Sort these endpoints
//! into the tail in reverse contraction order. All levels now share one
//! vertex prefix, and replay consists of following parent indices.

mod stream;
use super::super::{
    adjacency::by_index,
    children::{self, Child, Out, Session},
    mesh::{self, Layout},
    mesh_object::{self, convert_vertices, Interface},
    surface_load::run,
};
use super::*;
use crate::com::{com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, Guid};
use crate::types::{E_NOTIMPL, E_POINTER};
use std::sync::OnceLock;
pub use stream::D3DXCreatePMeshFromStream;

fn copy<T: Copy>(v: &[T]) -> Hr<Vec<T>> {
    let mut result = reserve(v.len())?;
    result.extend_from_slice(v);
    Ok(result)
}
unsafe fn write<T: Copy>(dst: *mut T, values: &[T]) -> Hr {
    checked_range(dst, values.len(), true)?;
    for (i, &v) in values.iter().enumerate() {
        dst.add(i).write_unaligned(v);
    }
    Ok(())
}
fn succeed(hr: HRESULT) -> Hr {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

struct Levels {
    full: Geometry,
    // Current progressive vertex index -> index in the source mesh.
    order: Vec<u32>,
    steps: Vec<Collapse>,
    adjacency: Vec<Triangle>,
}

impl Levels {
    fn new(
        mut full: Geometry,
        neighbors: Vec<Triangle>,
        weights: Weights,
        priorities: &[f32],
        minimum: u32,
        mode: u32,
    ) -> Hr<Self> {
        let stride = full.layout.stride;
        let nv = full.vertices.len() / stride;
        workspace(nv, full.faces.len())?;
        let mut steps = reserve(nv)?;
        let mut reduced = Geometry {
            layout: full.layout,
            vertices: copy(&full.vertices)?,
            faces: copy(&full.faces)?,
            options: full.options,
            attributes: copy(&full.attributes)?,
        };
        simplify_record(
            &mut reduced,
            &neighbors,
            weights,
            priorities,
            minimum,
            mode,
            Some(&mut steps),
        )?;
        drop(reduced);
        let mut inverse = filled(nv, BOUNDARY)?;
        let mut order = reserve(nv)?;
        for c in &steps {
            inverse[c.from as usize] = 0;
        }
        order.extend((0..nv as u32).filter(|&i| inverse[i as usize] == BOUNDARY));
        order.extend(steps.iter().rev().map(|c| c.from));
        if order.len() != nv {
            return Err(D3DXERR_INVALIDDATA);
        }
        let mut records = reserve(full.vertices.len())?;
        for (i, &id) in order.iter().enumerate() {
            inverse[id as usize] = i as u32;
            let begin = id as usize * stride;
            records.extend_from_slice(&full.vertices[begin..begin + stride]);
        }
        full.vertices = records;
        for id in full.faces.iter_mut().flatten() {
            *id = inverse[*id as usize];
        }
        for (i, c) in steps.iter_mut().enumerate() {
            c.from = inverse[c.from as usize];
            c.to = inverse[c.to as usize];
            if c.from as usize != nv - 1 - i || c.to >= c.from || c.faces == 0 {
                return Err(D3DXERR_INVALIDDATA);
            }
        }
        Ok(Self {
            full,
            order,
            steps,
            adjacency: neighbors,
        })
    }

    fn count(&self, level: usize, mode: u32) -> u32 {
        if mode == VERTEX {
            (self.order.len() - level) as u32
        } else if level == 0 {
            self.full.faces.len() as u32
        } else {
            self.steps[level - 1].faces
        }
    }
    fn closest(&self, requested: u32, mode: u32) -> usize {
        let i = self.steps.partition_point(|c| {
            if mode == VERTEX {
                c.from >= requested
            } else {
                c.faces >= requested
            }
        });
        if i < self.steps.len()
            && self.count(i + 1, mode).abs_diff(requested) < self.count(i, mode).abs_diff(requested)
        {
            i + 1
        } else {
            i
        }
    }
    fn mapping(&self, level: usize) -> Hr<Vec<u32>> {
        let mut map = reserve(self.order.len())?;
        map.extend(0..self.order.len() as u32);
        for c in self.steps[..level].iter().rev() {
            map[c.from as usize] = map[c.to as usize];
        }
        Ok(map)
    }
    fn snapshot(&self, level: usize) -> Hr<(Geometry, Vec<u32>)> {
        let nv = self.count(level, VERTEX);
        let nf = self.count(level, FACE) as usize;
        let map = self.mapping(level)?;
        let mut faces = reserve(nf)?;
        let mut attributes = reserve(nf)?;
        let mut originals = reserve(nf)?;
        for (i, face) in self.full.faces.iter().enumerate() {
            let [a, b, c] = face.map(|v| map[v as usize]);
            if a != b && b != c && c != a {
                if faces.len() >= nf {
                    return Err(D3DXERR_INVALIDDATA);
                }
                faces.push([a, b, c]);
                attributes.push(self.full.attributes[i]);
                originals.push(i as u32);
            }
        }
        if faces.len() != nf {
            return Err(D3DXERR_INVALIDDATA);
        }
        let len = nv as usize * self.full.layout.stride;
        Ok((
            Geometry {
                layout: self.full.layout,
                vertices: copy(&self.full.vertices[..len])?,
                faces,
                attributes,
                options: self.full.options,
            },
            originals,
        ))
    }

    fn neighbors(&self, level: usize) -> Hr<Vec<u32>> {
        if level == 0 {
            return copy(self.adjacency.as_flattened());
        }
        let (mesh, _) = self.snapshot(level)?;
        by_index(self.count(level, VERTEX) as usize, &mesh.faces)
    }
    fn duplicate(&self, options: u32, layout: Layout) -> Hr<Self> {
        // SHAREDVB requires the same device and an externally shared buffer.
        if options & 0x1000 != 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let vertices = convert_vertices(
            copy(&self.full.vertices)?,
            self.order.len() as u32,
            &self.full.layout,
            &layout,
        )?;
        Ok(Self {
            full: Geometry {
                layout,
                vertices,
                faces: copy(&self.full.faces)?,
                attributes: copy(&self.full.attributes)?,
                options,
            },
            order: copy(&self.order)?,
            steps: copy(&self.steps)?,
            adjacency: copy(&self.adjacency)?,
        })
    }
}

unsafe fn load(
    source: Object,
    adjacency: *const u32,
    attributes: *const Weights,
    priorities: *const f32,
    minimum: u32,
    mode: u32,
) -> Hr<(Interface, Levels, Weights, Vec<f32>)> {
    if source.is_null() || adjacency.is_null() || !matches!(mode, FACE | VERTEX) {
        return Err(D3DERR_INVALIDCALL);
    }
    let mesh = Mesh(source);
    let full = Geometry::read(mesh)?;
    let nv = full.vertices.len() / full.layout.stride;
    let nf = full.faces.len();
    workspace(nv, nf)?;
    let neighbors = read_array(adjacency.cast::<Triangle>(), nf)?;
    let weights = if attributes.is_null() {
        DEFAULT
    } else {
        checked_range(attributes, 1, false)?;
        attributes.read_unaligned()
    };
    let priority = if priorities.is_null() {
        filled(nv, 1.)?
    } else {
        read_array(priorities, nv)?
    };
    let levels = Levels::new(full, neighbors, weights, &priority, minimum, mode)?;
    Ok((device(mesh)?, levels, weights, priority))
}

struct Simple {
    device: Interface,
    levels: Levels,
    weights: Weights,
    priorities: Vec<f32>,
    at: Session<usize>,
}
type SThis = *mut ComObj<Simple>;
impl Child for Simple {
    const IID: Guid = guid("667ea4c7-f1cd-4386-b523-7c0290b83cc5");
    fn device(&self) -> &Interface {
        &self.device
    }
    fn table() -> *const usize {
        static TABLE: OnceLock<[usize; 19]> = OnceLock::new();
        register_vtable_once(&TABLE, || {
            [
                children::query::<Simple> as *const () as usize,
                com_add_ref::<Simple> as *const () as usize,
                com_release::<Simple> as *const () as usize,
                simple_count::<FACE, false> as *const () as usize,
                simple_count::<VERTEX, false> as *const () as usize,
                simple_fvf as *const () as usize,
                simple_declaration as *const () as usize,
                simple_options as *const () as usize,
                children::get_device::<Simple> as *const () as usize,
                simple_clone_fvf as *const () as usize,
                simple_clone as *const () as usize,
                simple_progressive_fvf as *const () as usize,
                simple_progressive as *const () as usize,
                reduce_to::<FACE> as *const () as usize,
                reduce_to::<VERTEX> as *const () as usize,
                simple_count::<FACE, true> as *const () as usize,
                simple_count::<VERTEX, true> as *const () as usize,
                get_attributes as *const () as usize,
                get_priorities as *const () as usize,
            ]
        })
    }
}

pub unsafe extern "win64" fn D3DXCreateSPMesh(
    source: Object,
    adjacency: *const u32,
    attributes: *const [f32; 15],
    priorities: *const f32,
    out: Out,
) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let (device, levels, weights, priorities) =
            load(source, adjacency, attributes, priorities, 3, VERTEX)?;
        let object = Simple {
            device,
            levels,
            weights,
            priorities,
            at: Session::new(0),
        };
        checked_range(out, 1, true)?;
        out.write_unaligned(ComObj::new(Simple::table(), object).cast());
        Ok(())
    })
}

unsafe extern "win64" fn simple_count<const MODE: u32, const MAX: bool>(this: SThis) -> u32 {
    let object = ComObj::inner(this);
    object
        .at
        .edit(|at| Ok(object.levels.count(if MAX { 0 } else { *at }, MODE)))
        .unwrap_or(0)
}
unsafe extern "win64" fn simple_fvf(this: SThis) -> u32 {
    let mut fvf = 0;
    let layout = &ComObj::inner(this).levels.full.layout;
    if mesh::to_fvf(layout.elements.as_ptr(), &mut fvf) < 0 {
        0
    } else {
        fvf
    }
}
unsafe extern "win64" fn simple_declaration(this: SThis, out: *mut Element) -> HRESULT {
    let layout = &ComObj::inner(this).levels.full.layout;
    run(|| write(out, &layout.elements[..=layout.count]))
}
unsafe extern "win64" fn simple_options(this: SThis) -> u32 {
    ComObj::inner(this).levels.full.options
}
unsafe extern "win64" fn get_attributes(this: SThis, out: *mut Weights) -> HRESULT {
    run(|| write(out, &[ComObj::inner(this).weights]))
}
unsafe extern "win64" fn get_priorities(this: SThis, out: *mut f32) -> HRESULT {
    run(|| write(out, &ComObj::inner(this).priorities))
}
unsafe extern "win64" fn reduce_to<const MODE: u32>(this: SThis, requested: u32) -> HRESULT {
    let object = ComObj::inner(this);
    run(|| {
        object.at.edit(|at| {
            let upper = object.levels.count(*at, MODE);
            if requested > upper {
                return Err(D3DERR_INVALIDCALL);
            }
            // Reduction is one-way. A collapse on an interior edge removes two
            // faces, so preserve the requested minimum between achievable levels.
            let mut next = object.levels.closest(requested, MODE);
            if next > 0 && object.levels.count(next, MODE) < requested {
                next -= 1
            }
            *at = next.max(*at);
            Ok(())
        })
    })
}
unsafe fn clone_simple(
    this: SThis,
    options: u32,
    layout: Layout,
    dev: Object,
    adj: *mut u32,
    remap: *mut u32,
    out: Out,
) -> Hr {
    checked_range(out, 1, true)?;
    let object = ComObj::inner(this);
    let at = object.at.edit(|at| Ok(*at))?;
    let nv = object.levels.count(at, VERTEX);
    let (mut mesh, _) = object.levels.snapshot(at)?;
    let neighbors = if adj.is_null() {
        None
    } else {
        Some(object.levels.neighbors(at)?)
    };
    mesh.vertices = convert_vertices(mesh.vertices, nv, &mesh.layout, &layout)?;
    mesh.layout = layout;
    let result = mesh.create(dev, options)?;
    checked_range(out, 1, true)?;
    if !remap.is_null() {
        checked_range(remap, nv as usize, true)?
    }
    if let Some(values) = neighbors {
        write(adj, &values)?;
    }
    if !remap.is_null() {
        write(remap, &object.levels.order[..nv as usize])?;
    }
    out.write_unaligned(result.into_raw());
    Ok(())
}
unsafe extern "win64" fn simple_clone(
    this: SThis,
    options: u32,
    decl: *const Element,
    dev: Object,
    adj: *mut u32,
    remap: *mut u32,
    out: Out,
) -> HRESULT {
    run(|| clone_simple(this, options, Layout::read(decl)?, dev, adj, remap, out))
}
unsafe extern "win64" fn simple_clone_fvf(
    this: SThis,
    options: u32,
    fvf: u32,
    dev: Object,
    adj: *mut u32,
    remap: *mut u32,
    out: Out,
) -> HRESULT {
    run(|| clone_simple(this, options, Layout::from_fvf(fvf)?, dev, adj, remap, out))
}

unsafe fn progressive_from_simple(
    this: SThis,
    options: u32,
    layout: Layout,
    dev: Object,
    remap: *mut u32,
    errors: *mut f32,
    out: Out,
) -> Hr {
    checked_range(out, 1, true)?;
    let object = ComObj::inner(this);
    let at = object.at.edit(|at| Ok(*at))?;
    let mut levels = object.levels.duplicate(options, layout)?;
    levels.steps.truncate(at);
    let p = Progress::new(Interface::retain(dev)?, levels, 0, 0, at)?;
    let nv = object.levels.order.len();
    let nf = object.levels.full.faces.len();
    checked_range(out, 1, true)?;
    if !remap.is_null() {
        checked_range(remap, nv, true)?
    }
    if !errors.is_null() {
        let mut values = filled(nf, 0.)?;
        let mut high = nf;
        let mut error = 0f32;
        for step in &object.levels.steps[..at] {
            error = error.max(step.error);
            let remaining = step.faces as usize;
            values[remaining..high].fill(error);
            high = remaining;
        }
        values[..high].fill(error);
        write(errors, &values)?;
    }
    if !remap.is_null() {
        write(remap, &object.levels.order)?;
    }
    p.publish(out)
}
unsafe extern "win64" fn simple_progressive(
    this: SThis,
    options: u32,
    decl: *const Element,
    dev: Object,
    remap: *mut u32,
    errors: *mut f32,
    out: Out,
) -> HRESULT {
    run(|| progressive_from_simple(this, options, Layout::read(decl)?, dev, remap, errors, out))
}
unsafe extern "win64" fn simple_progressive_fvf(
    this: SThis,
    options: u32,
    fvf: u32,
    dev: Object,
    remap: *mut u32,
    errors: *mut f32,
    out: Out,
) -> HRESULT {
    run(|| {
        progressive_from_simple(
            this,
            options,
            Layout::from_fvf(fvf)?,
            dev,
            remap,
            errors,
            out,
        )
    })
}

struct Playback {
    levels: Levels,
    // Larger contraction counts correspond to smaller meshes.
    first: usize,
    at: usize,
    last: usize,
    mesh: Interface,
    locked: [bool; 2],
    writable: bool,
}
struct Progress {
    device: Interface,
    playback: Session<Playback>,
}
type This = *mut ComObj<Progress>;

impl Playback {
    unsafe fn sync(&mut self) -> Hr {
        if self.locked.contains(&true) {
            return Err(D3DERR_INVALIDCALL);
        }
        if !self.writable {
            return Ok(());
        }
        // Keep modifications to the visible prefix of the vertex buffer.
        // Arbitrary index edits would invalidate the contraction history.
        let mesh = Geometry::read_base(Mesh(self.mesh.ptr()))?;
        let (old, _) = self.levels.snapshot(self.at)?;
        if mesh.faces != old.faces || mesh.vertices.len() != old.vertices.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        self.levels.full.vertices[..mesh.vertices.len()].copy_from_slice(&mesh.vertices);
        Ok(())
    }
    unsafe fn change(&mut self, device: Object, at: usize) -> Hr {
        if at == self.at {
            return Ok(());
        }
        self.sync()?;
        let (mesh, _) = self.levels.snapshot(at)?;
        let replacement = mesh.create(device, mesh.options)?;
        self.mesh = replacement;
        self.at = at;
        self.writable = false;
        Ok(())
    }
}

impl Progress {
    unsafe fn new(
        device: Interface,
        levels: Levels,
        first: usize,
        at: usize,
        last: usize,
    ) -> Hr<Self> {
        if first > at || at > last || last > levels.steps.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        let (current, _) = levels.snapshot(at)?;
        let mesh = current.create(device.ptr(), current.options)?;
        let playback = Session::new(Playback {
            levels,
            first,
            at,
            last,
            mesh,
            locked: [false; 2],
            writable: false,
        });
        Ok(Self { device, playback })
    }
    unsafe fn publish(self, out: Out) -> Hr {
        checked_range(out, 1, true)?;
        out.write_unaligned(ComObj::new(Self::table(), self).cast());
        Ok(())
    }
}

impl Child for Progress {
    const IID: Guid = guid("8875769a-d579-4088-aaeb-534d1ad84e96");
    fn device(&self) -> &Interface {
        &self.device
    }
    fn table() -> *const usize {
        static TABLE: OnceLock<[usize; 39]> = OnceLock::new();
        register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                com_add_ref::<Progress> as *const () as usize,
                com_release::<Progress> as *const () as usize,
                draw as *const () as usize,
                count::<FACE, 0> as *const () as usize,
                count::<VERTEX, 0> as *const () as usize,
                get::<6> as *const () as usize,
                declaration as *const () as usize,
                get::<8> as *const () as usize,
                get::<9> as *const () as usize,
                children::get_device::<Progress> as *const () as usize,
                clone_fvf as *const () as usize,
                clone_mesh as *const () as usize,
                get_buffer::<13> as *const () as usize,
                get_buffer::<14> as *const () as usize,
                lock::<0> as *const () as usize,
                unlock::<0> as *const () as usize,
                lock::<1> as *const () as usize,
                unlock::<1> as *const () as usize,
                table as *const () as usize,
                convert::<20> as *const () as usize,
                convert::<21> as *const () as usize,
                crate::bridge_entry!(generate_adjacency) as usize,
                semantics as *const () as usize,
                clone_progressive_fvf as *const () as usize,
                clone_progressive as *const () as usize,
                change::<FACE> as *const () as usize,
                change::<VERTEX> as *const () as usize,
                count::<FACE, 1> as *const () as usize,
                count::<FACE, 2> as *const () as usize,
                count::<VERTEX, 1> as *const () as usize,
                count::<VERTEX, 2> as *const () as usize,
                save as *const () as usize,
                optimize as *const () as usize,
                optimize_base as *const () as usize,
                trim::<FACE> as *const () as usize,
                trim::<VERTEX> as *const () as usize,
                get_adjacency as *const () as usize,
                history as *const () as usize,
            ]
        })
    }
}
pub unsafe extern "win64" fn D3DXGeneratePMesh(
    source: Object,
    adjacency: *const u32,
    attributes: *const [f32; 15],
    priorities: *const f32,
    minimum: u32,
    mode: u32,
    out: Out,
) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let (device, levels, _, _) =
            load(source, adjacency, attributes, priorities, minimum, mode)?;
        let last = levels.steps.len();
        Progress::new(device, levels, 0, 0, last)?.publish(out)
    })
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: Out) -> HRESULT {
    if checked_range(iid, 1, false).is_err() || checked_range(out, 1, true).is_err() {
        return E_POINTER;
    }
    qi_helper(
        this,
        iid,
        out,
        &[Progress::IID, guid("7ed943dd-52e8-40b5-a8d8-76685c406330")],
    )
}
unsafe fn edit(this: This, work: impl FnOnce(&mut Playback) -> Hr) -> HRESULT {
    run(|| ComObj::inner(this).playback.edit(work))
}
unsafe extern "win64" fn draw(this: This, attribute: u32) -> HRESULT {
    edit(this, |p| p.mesh.request(3, [attribute as u64]))
}
unsafe extern "win64" fn count<const MODE: u32, const LIMIT: u8>(this: This) -> u32 {
    ComObj::inner(this)
        .playback
        .edit(|p| {
            let at = match LIMIT {
                1 => p.first,
                2 => p.last,
                _ => p.at,
            };
            Ok(p.levels.count(at, MODE))
        })
        .unwrap_or_default()
}
unsafe extern "win64" fn get<const SLOT: usize>(this: This) -> u32 {
    ComObj::inner(this)
        .playback
        .edit(|p| Mesh(p.mesh.ptr()).get(SLOT))
        .unwrap_or_default()
}
unsafe extern "win64" fn declaration(this: This, out: *mut Element) -> HRESULT {
    edit(this, |p| p.mesh.request(7, [out as u64]))
}
unsafe extern "win64" fn clone_fvf(
    this: This,
    options: u32,
    fvf: u32,
    dev: Object,
    out: Out,
) -> HRESULT {
    edit(this, |p| {
        p.mesh
            .request(11, [options as u64, fvf as u64, dev as u64, out as u64])
    })
}
unsafe extern "win64" fn clone_mesh(
    this: This,
    options: u32,
    decl: *const Element,
    dev: Object,
    out: Out,
) -> HRESULT {
    edit(this, |p| {
        p.mesh
            .request(12, [options as u64, decl as u64, dev as u64, out as u64])
    })
}
unsafe extern "win64" fn get_buffer<const SLOT: usize>(this: This, out: Out) -> HRESULT {
    edit(this, |p| {
        p.mesh.request(SLOT, [out as u64])?;
        p.writable = true;
        Ok(())
    })
}
unsafe extern "win64" fn lock<const I: usize>(this: This, flags: u32, out: Out) -> HRESULT {
    edit(this, |p| {
        if p.locked[I] {
            return Err(D3DERR_INVALIDCALL);
        }
        p.mesh.request(15 + 2 * I, [flags as u64, out as u64])?;
        p.locked[I] = true;
        p.writable |= flags & 0x10 == 0;
        Ok(())
    })
}
unsafe extern "win64" fn unlock<const I: usize>(this: This) -> HRESULT {
    edit(this, |p| {
        if !p.locked[I] {
            return Err(D3DERR_INVALIDCALL);
        }
        p.mesh.request(16 + 2 * I, [])?;
        p.locked[I] = false;
        Ok(())
    })
}
unsafe extern "win64" fn table(this: This, rows: Object, size: *mut u32) -> HRESULT {
    edit(this, |p| p.mesh.request(19, [rows as u64, size as u64]))
}
unsafe extern "win64" fn convert<const SLOT: usize>(
    this: This,
    input: *const u32,
    out: *mut u32,
) -> HRESULT {
    edit(this, |p| p.mesh.request(SLOT, [input as u64, out as u64]))
}
unsafe extern "win64" fn generate_adjacency(this: This, epsilon: f32, out: *mut u32) -> HRESULT {
    edit(this, |p| {
        succeed(mesh_object::generate_adjacency(p.mesh.ptr(), epsilon, out))
    })
}
crate::win64_bridge!(fn generate_adjacency(This,f32,*mut u32)->HRESULT);

unsafe extern "win64" fn semantics(this: This, decl: *const Element) -> HRESULT {
    edit(this, |p| {
        let layout = Layout::read(decl)?;
        p.mesh.request(23, [layout.elements.as_ptr() as u64])?;
        p.levels.full.layout = layout;
        Ok(())
    })
}
unsafe fn duplicate(p: &mut Playback, options: u32, layout: Layout, dev: Object, out: Out) -> Hr {
    checked_range(out, 1, true)?;
    p.sync()?;
    let levels = p.levels.duplicate(options, layout)?;
    Progress::new(Interface::retain(dev)?, levels, p.first, p.at, p.last)?.publish(out)
}
unsafe extern "win64" fn clone_progressive(
    this: This,
    options: u32,
    decl: *const Element,
    dev: Object,
    out: Out,
) -> HRESULT {
    edit(this, |p| {
        duplicate(p, options, Layout::read(decl)?, dev, out)
    })
}
unsafe extern "win64" fn clone_progressive_fvf(
    this: This,
    options: u32,
    fvf: u32,
    dev: Object,
    out: Out,
) -> HRESULT {
    edit(this, |p| {
        duplicate(p, options, Layout::from_fvf(fvf)?, dev, out)
    })
}
unsafe extern "win64" fn change<const MODE: u32>(this: This, requested: u32) -> HRESULT {
    edit(this, |p| {
        let next = p.levels.closest(requested, MODE).clamp(p.first, p.last);
        p.change(ComObj::inner(this).device.ptr(), next)
    })
}
unsafe extern "win64" fn get_adjacency(this: This, out: *mut u32) -> HRESULT {
    edit(this, |p| {
        let mut adjacent = p.levels.neighbors(p.at)?;
        let capacity = p.levels.count(p.first, FACE) as usize * 3;
        adjacent
            .try_reserve(capacity - adjacent.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        adjacent.resize(capacity, BOUNDARY);
        write(out, &adjacent)
    })
}
unsafe extern "win64" fn history(this: This, out: *mut u32) -> HRESULT {
    edit(this, |p| {
        let nv = p.levels.count(p.first, VERTEX) as usize;
        let mut parents = reserve(nv)?;
        parents.extend(0..nv as u32);
        for step in &p.levels.steps[p.first..p.last] {
            parents[step.from as usize] = step.to;
        }
        write(out, &parents)
    })
}
unsafe extern "win64" fn optimize(
    this: This,
    flags: u32,
    adj: *mut u32,
    faces: *mut u32,
    vertices: Out,
    out: Out,
) -> HRESULT {
    edit(this, |p| {
        p.sync()?;
        let input = p.levels.neighbors(p.at)?;
        p.mesh.request(
            26,
            [
                flags as u64,
                input.as_ptr() as u64,
                adj as u64,
                faces as u64,
                vertices as u64,
                out as u64,
            ],
        )
    })
}

unsafe extern "win64" fn trim<const MODE: u32>(
    this: This,
    min: u32,
    max: u32,
    faces: *mut u32,
    vertices: *mut u32,
) -> HRESULT {
    edit(this, |p| {
        if min > max {
            return Err(D3DERR_INVALIDCALL);
        }
        let levels = &p.levels;
        let first = levels.closest(max, MODE).clamp(p.first, p.last);
        let last = levels.closest(min, MODE).clamp(first, p.last);
        let (_, before) = levels.snapshot(p.first)?;
        let (_, after) = levels.snapshot(first)?;
        let mut inverse = filled(levels.full.faces.len(), BOUNDARY)?;
        for (id, &full) in before.iter().enumerate() {
            inverse[full as usize] = id as u32;
        }
        let mut remap = filled(before.len(), BOUNDARY)?;
        for (new, &full) in after.iter().enumerate() {
            let id = inverse[full as usize];
            if id == BOUNDARY {
                return Err(D3DXERR_INVALIDDATA);
            }
            remap[id as usize] = new as u32;
        }
        let nv = levels.count(first, VERTEX) as usize;
        let old_nv = levels.count(p.first, VERTEX) as usize;
        if !vertices.is_null() {
            checked_range(vertices, old_nv, true)?;
        }
        if !faces.is_null() {
            checked_range(faces, remap.len(), true)?;
        }
        p.change(ComObj::inner(this).device.ptr(), p.at.clamp(first, last))?;
        if !vertices.is_null() {
            checked_range(vertices, old_nv, true)?;
        }
        if !faces.is_null() {
            write(faces, &remap)?;
        }
        if !vertices.is_null() {
            for i in 0..old_nv {
                vertices
                    .add(i)
                    .write_unaligned(if i < nv { i as u32 } else { BOUNDARY });
            }
        }
        p.first = first;
        p.last = last;
        Ok(())
    })
}

// Only permute slots that survive all the way to the base. This preserves
// the insertion points of the other triangles at every intermediate level.
unsafe extern "win64" fn optimize_base(this: This, flags: u32, faces: *mut u32) -> HRESULT {
    edit(this, |p| {
        let reorder = flags & 0x0c00_0000;
        if flags & !0x3f40_0000 != 0 || flags & 0x0e00_0000 == 0 || reorder == 0x0c00_0000 {
            return Err(D3DERR_INVALIDCALL);
        }
        p.sync()?;
        let (base, original) = p.levels.snapshot(p.last)?;
        let neighbors = p.levels.neighbors(p.last)?;
        let mut groups = reserve(base.faces.len())?;
        groups.extend(neighbors.chunks_exact(3).map(|v| [v[0], v[1], v[2]]));
        let order = mesh_object::face_permutation(
            flags,
            &base.faces,
            p.levels.count(p.last, VERTEX),
            &base.attributes,
            &groups,
        )?;
        let mut next = p
            .levels
            .duplicate(p.levels.full.options, p.levels.full.layout)?;
        let mut inverse = reserve(next.full.faces.len())?;
        inverse.extend(0..next.full.faces.len() as u32);
        for (&out, &id) in original.iter().zip(&order) {
            let src = original[id as usize] as usize;
            inverse[src] = out;
            next.full.faces[out as usize] = p.levels.full.faces[src];
            next.full.attributes[out as usize] = p.levels.full.attributes[src];
            next.adjacency[out as usize] = p.levels.adjacency[src];
        }
        for i in next.adjacency.iter_mut().flatten() {
            if *i != BOUNDARY {
                *i = inverse[*i as usize];
            }
        }
        let (mesh, _) = next.snapshot(p.at)?;
        let replacement = mesh.create(ComObj::inner(this).device.ptr(), mesh.options)?;
        if !faces.is_null() {
            let (_, active) = p.levels.snapshot(p.first)?;
            let mut location = filled(inverse.len(), BOUNDARY)?;
            for (index, &full) in active.iter().enumerate() {
                location[full as usize] = index as u32;
            }
            let mut remap = reserve(active.len())?;
            for full in active {
                remap.push(location[inverse[full as usize] as usize]);
            }
            write(faces, &remap)?;
        }
        p.levels = next;
        p.mesh = replacement;
        p.writable = false;
        Ok(())
    })
}

unsafe extern "win64" fn save(
    this: This,
    stream: Object,
    materials: Object,
    effects: Object,
    count: u32,
) -> HRESULT {
    edit(this, |p| {
        if stream.is_null() || count != 0 && materials.is_null() && effects.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        p.sync()?;
        stream::save(p, stream, materials, effects, count)
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::mesh_object::tests::TestDevice;
    use super::super::tests::{grid, neighbors};
    use super::*;
    use std::ptr::null;

    #[test]
    fn replay_preserves_prefix_and_reaches_every_recorded_face_count() {
        let mesh = grid(8);
        let adj = neighbors(&mesh);
        let levels = Levels::new(mesh, adj, DEFAULT, &[1.; 64], 10, FACE).unwrap();
        assert!(levels.steps.len() > 10);
        for level in 0..=levels.steps.len() {
            let (g, rows) = levels.snapshot(level).unwrap();
            assert_eq!(g.faces.len(), levels.count(level, FACE) as usize);
            assert_eq!(rows.len(), g.faces.len());
            assert_eq!(levels.closest(g.faces.len() as u32, FACE), level);
            let nv = levels.count(level, VERTEX);
            assert!(g.faces.iter().flatten().all(|&v| v < nv));
            assert_eq!(
                g.vertices,
                &levels.full.vertices[..nv as usize * g.layout.stride]
            );
        }
    }

    #[test]
    fn reduction_and_clone_return_real_mesh_remaps_and_weight_vectors() {
        unsafe {
            let mut dev = TestDevice::new();
            let grid = grid(2);
            let neighbors = neighbors(&grid);
            let src = grid.create(dev.ptr(), 0x110).unwrap();
            let mut raw = 11usize as Object;
            assert_eq!(
                D3DXCreateSPMesh(src.ptr(), null(), null(), null(), &mut raw),
                D3DERR_INVALIDCALL
            );
            assert_eq!(raw as usize, 11);
            let values = [1., 2., 3., 4.];
            assert_eq!(
                D3DXCreateSPMesh(
                    src.ptr(),
                    neighbors.as_ptr().cast(),
                    null(),
                    values.as_ptr(),
                    &mut raw
                ),
                S_OK
            );
            let object = Interface::adopt(raw).unwrap();
            let mut weights = [0.; 4];
            assert_eq!(get_priorities(raw.cast(), weights.as_mut_ptr()), S_OK);
            assert_eq!(weights, values);
            object.request(13, [1]).unwrap();
            assert_eq!(Mesh(raw).get(3).unwrap(), 1);
            assert_eq!(Mesh(raw).get(15).unwrap(), 2);
            assert_eq!(object.request(14, [4]), Err(D3DERR_INVALIDCALL));
            let mut remap = [BOUNDARY; 4];
            let mut mesh = null_mut();
            assert_eq!(
                simple_clone_fvf(
                    raw.cast(),
                    0x110,
                    0x152,
                    dev.ptr(),
                    null_mut(),
                    remap.as_mut_ptr(),
                    &mut mesh
                ),
                S_OK
            );
            let clone = Interface::adopt(mesh).unwrap();
            let current = Geometry::read(Mesh(clone.ptr())).unwrap();
            assert_eq!(current.faces.len(), 1);
            for (i, &original) in remap[..3].iter().enumerate() {
                let offset = original as usize * 36;
                assert_eq!(
                    current.vertices[i * 36..i * 36 + 36],
                    grid.vertices[offset..offset + 36]
                );
            }
            assert_eq!(remap[3], BOUNDARY);
            drop((object, clone, src));
            assert_eq!(dev.live.get(), 0);
        }
    }

    #[test]
    fn progressive_mesh_locks_clones_trims_and_restores_vertex_changes() {
        unsafe {
            let mut dev = TestDevice::new();
            let grid = grid(4);
            let adj = neighbors(&grid);
            let src = grid.create(dev.ptr(), 0x110).unwrap();
            let mut raw = 13usize as Object;
            let input = adj.as_ptr().cast();
            assert_eq!(
                D3DXGeneratePMesh(src.ptr(), input, null(), null(), 4, 0, &mut raw),
                D3DERR_INVALIDCALL
            );
            assert_eq!(raw as usize, 13);
            assert_eq!(
                D3DXGeneratePMesh(src.ptr(), input, null(), null(), 4, VERTEX, &mut raw),
                S_OK
            );
            let object = Interface::adopt(raw).unwrap();
            let mesh = Mesh(raw);
            let min = mesh.get(31).unwrap();
            assert!((4..16).contains(&min));
            assert_eq!(mesh.get(5).unwrap(), 16);
            let mut bytes = null_mut();
            assert_eq!(lock::<0>(raw.cast(), 0, &mut bytes), S_OK);
            assert_eq!(object.request(27, [0]), Err(D3DERR_INVALIDCALL));
            bytes.cast::<f32>().write_unaligned(23.);
            object.request(16, []).unwrap();
            object.request(27, [0]).unwrap();
            assert_eq!(mesh.get(5).unwrap(), min);
            object.request(26, [u32::MAX as u64]).unwrap();
            assert_eq!(mesh.get(4).unwrap(), 18);
            let current = Geometry::read_base(mesh).unwrap();
            assert_eq!(&current.vertices[..4], &23f32.to_le_bytes());
            let mut parents = [BOUNDARY; 16];
            assert_eq!(history(raw.cast(), parents.as_mut_ptr()), S_OK);
            assert!(parents.iter().enumerate().all(|(i, &x)| x as usize <= i));
            let mut clone = null_mut();
            assert_eq!(
                clone_progressive_fvf(raw.cast(), 0x110, 0x112, dev.ptr(), &mut clone),
                S_OK
            );
            let second = Interface::adopt(clone).unwrap();
            second.request(36, [min as u64, 12, 0, 0]).unwrap();
            assert_eq!(Mesh(clone).get(30).unwrap(), 12);
            assert_eq!(Mesh(clone).get(5).unwrap(), 12);
            assert_eq!(mesh.get(5).unwrap(), 16);
            second.request(34, [0x04000000, 0]).unwrap();
            drop((object, second, src));
            assert_eq!(dev.live.get(), 0);
        }
    }
}
