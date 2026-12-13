// SPDX-License-Identifier: LGPL-2.1-or-later
// Find and Destroy adapted from Wine 12.0-rc2 dlls/d3dx9_36/mesh.c
// (LGPL-2.1-or-later). Copyright (C) 2005 Henri Verbeet, 2006 Ivan Gyurdiev,
// 2009 David Adam, 2010 Tony Wasserka, 2011 Dylan Smith, 2011 Michael Mc Donnell,
// 2013 Christian Costa. Layouts from include/d3dx9anim.h, (C) 2011 Dylan Smith.
//! D3DX9 frame hierarchies. The other four exports are stubs in Wine. Their
//! contracts are documented under Microsoft Learn, Direct3D 9 Animation Functions.
//! All storage, including registered matrices, stays owned by the caller.

use super::checked_method as method;
use super::{math, mesh_cpu, D3DERR_INVALIDCALL, D3DXMATRIX, D3DXVECTOR3, HRESULT, S_OK};
use crate::kernel32::memory::inaccessible;
use crate::types::E_OUTOFMEMORY;
use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of, addr_of_mut, null_mut};

type FrameResult<T> = Result<T, HRESULT>;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Frame {
    pub(super) name: *const u8,
    pub(super) matrix: D3DXMATRIX,
    pub(super) meshes: *mut Container,
    pub(super) sibling: *mut Frame,
    pub(super) child: *mut Frame,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Container {
    pub(super) name: *const u8,
    pub(super) kind: u32,
    pub(super) mesh: *mut c_void,
    pub(super) materials: *const c_void,
    pub(super) effects: *const c_void,
    pub(super) num_materials: u32,
    pub(super) adjacency: *const u32,
    pub(super) skin_info: *mut c_void,
    pub(super) next: *mut Container,
}

const _: () = {
    assert!(size_of::<Frame>() == 96);
    assert!(offset_of!(Frame, matrix) == 8);
    assert!(offset_of!(Frame, meshes) == 72);
    assert!(offset_of!(Frame, sibling) == 80);
    assert!(offset_of!(Frame, child) == 88);
    assert!(size_of::<Container>() == 72);
    assert!(offset_of!(Container, kind) == 8);
    assert!(offset_of!(Container, mesh) == 16);
    assert!(offset_of!(Container, next) == 64);
};

fn check<T>(ptr: *const T, write: bool) -> FrameResult<()> {
    if ptr.is_null() || inaccessible(ptr as usize, size_of::<T>(), write).is_some() {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(())
}

fn claim<T>(seen: &mut HashSet<usize>, node: *mut T) -> FrameResult<()> {
    check(node, false)?;
    seen.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    if !seen.insert(node as usize) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(())
}

// Finish the entire sibling chain before visiting children in FIFO order.
// A visitor returns the context for the children, or None to stop at a match.
// Read individual fields only: the matrix need not be initialized for Find.
pub(super) unsafe fn walk<T: Copy>(
    root: *mut Frame,
    context: T,
    seen: &mut HashSet<usize>,
    mut visit: impl FnMut(*mut Frame, T) -> FrameResult<Option<T>>,
) -> FrameResult<*mut Frame> {
    if root.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut pending = VecDeque::new();
    let (mut frame, mut parent) = (root, context);
    loop {
        while !frame.is_null() {
            claim(seen, frame)?;
            let Some(child_context) = visit(frame, parent)? else {
                return Ok(frame);
            };
            let child = addr_of!((*frame).child).read_unaligned();
            if !child.is_null() {
                pending.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                pending.push_back((child, child_context));
            }
            frame = addr_of!((*frame).sibling).read_unaligned();
        }
        let Some(next) = pending.pop_front() else {
            return Ok(null_mut());
        };
        (frame, parent) = next;
    }
}

unsafe fn containers(
    frame: *mut Frame,
    seen: &mut HashSet<usize>,
    mut visit: impl FnMut(*mut Container) -> FrameResult<()>,
) -> FrameResult<()> {
    let mut mesh = addr_of!((*frame).meshes).read_unaligned();
    while !mesh.is_null() {
        claim(seen, mesh)?;
        let next = addr_of!((*mesh).next).read_unaligned();
        visit(mesh)?;
        mesh = next;
    }
    Ok(())
}

// Compare raw LPCSTR bytes, preserving both non-UTF8 names and the distinction
// between an empty string and a null name. Check every 4 KiB guest page.
pub(super) unsafe fn name_bytes<'a>(name: *const u8) -> FrameResult<Option<&'a [u8]>> {
    if name.is_null() {
        return Ok(None);
    }
    let mut len = 0;
    loop {
        let ptr = name.wrapping_add(len);
        if len == 0 || ptr as usize & 4095 == 0 {
            check(ptr, false)?;
        }
        if ptr.read_unaligned() == 0 {
            return Ok(Some(std::slice::from_raw_parts(name, len)));
        }
        if len == isize::MAX as usize {
            return Err(D3DERR_INVALIDCALL);
        }
        len += 1;
    }
}

// Compression accepts a null hierarchy. For supplied hierarchies, check the
// transformation data and names without following unrelated mesh containers.
pub(super) unsafe fn validate_transforms(root: *mut c_void) -> FrameResult<usize> {
    if root.is_null() {
        return Ok(0);
    }
    let mut seen = HashSet::new();
    walk(root.cast(), (), &mut seen, |frame, ()| {
        name_bytes(addr_of!((*frame).name).read_unaligned())?;
        let matrix = addr_of!((*frame).matrix);
        if matrix
            .read_unaligned()
            .m
            .iter()
            .flatten()
            .any(|x| !x.is_finite())
        {
            crate::report_boundary_nan(
                "ID3DXKeyframedAnimationSet::Compress",
                matrix as usize,
                size_of::<D3DXMATRIX>(),
                "non-finite hierarchy transform",
            );
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Some(()))
    })?;
    Ok(seen.len())
}

pub unsafe extern "win64" fn D3DXFrameFind(root: *const c_void, name: *const u8) -> *mut c_void {
    if root.is_null() {
        return null_mut();
    }
    let Ok(target) = name_bytes(name) else {
        return null_mut();
    };
    walk(
        root.cast_mut().cast(),
        (),
        &mut HashSet::new(),
        |frame, ()| {
            let candidate = addr_of!((*frame).name).read_unaligned();
            // For a null search Wine only compares the name pointer.
            let matched = if target.is_none() {
                candidate.is_null()
            } else {
                name_bytes(candidate)? == target
            };
            Ok((!matched).then_some(()))
        },
    )
    .unwrap_or(null_mut())
    .cast()
}

pub unsafe extern "win64" fn D3DXFrameNumNamedMatrices(root: *const c_void) -> u32 {
    let mut count = 0u32;
    let result = walk(
        root.cast_mut().cast(),
        (),
        &mut HashSet::new(),
        |frame, ()| {
            if !addr_of!((*frame).name).read_unaligned().is_null() {
                count = count.checked_add(1).ok_or(D3DERR_INVALIDCALL)?;
            }
            Ok(Some(()))
        },
    );
    result.map_or(0, |_| count)
}

unsafe fn append(parent: *mut Frame, child: *mut Frame) -> FrameResult<()> {
    // Check both trees with the same set before editing the single tail link.
    // This also rejects a child containing the parent or an existing descendant.
    let mut seen = HashSet::new();
    for root in [parent, child] {
        walk(root, (), &mut seen, |_, ()| Ok(Some(())))?;
    }
    let mut link = addr_of_mut!((*parent).child);
    loop {
        let current = link.read_unaligned();
        if current.is_null() {
            check(link, true)?;
            link.write_unaligned(child);
            return Ok(());
        }
        link = addr_of_mut!((*current).sibling);
    }
}

pub unsafe extern "win64" fn D3DXFrameAppendChild(
    parent: *mut c_void,
    child: *const c_void,
) -> HRESULT {
    append(parent.cast(), child.cast_mut().cast())
        .err()
        .unwrap_or(S_OK)
}

unsafe fn invoke(method: usize, this: *mut c_void, a: u64, b: u64) -> FrameResult<()> {
    let hr = crate::call_guest8(method, this as u64, a, b, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    Ok(())
}

unsafe fn register(root: *mut Frame, controller: *mut c_void) -> FrameResult<()> {
    let register_output = method(controller, 7)?; // ID3DXAnimationController
    let mut outputs = Vec::new();
    walk(root, (), &mut HashSet::new(), |frame, ()| {
        let name = addr_of!((*frame).name).read_unaligned();
        if !name.is_null() {
            name_bytes(name)?;
            let matrix = addr_of_mut!((*frame).matrix);
            check(matrix, true)?;
            outputs.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            outputs.push((name, matrix));
        }
        Ok(Some(()))
    })?;
    // RegisterAnimationOutput(name, matrix, NULL, NULL, NULL). Keep the
    // original matrix address: the controller writes it during animation.
    for (name, matrix) in outputs {
        invoke(register_output, controller, name as u64, matrix as u64)?;
    }
    Ok(())
}

pub unsafe extern "win64" fn D3DXFrameRegisterNamedMatrices(
    root: *mut c_void,
    controller: *mut c_void,
) -> HRESULT {
    register(root.cast(), controller).err().unwrap_or(S_OK)
}

enum Release {
    SetLink(*mut *mut Frame, *mut Frame),
    Mesh(*mut Container),
    Frame(*mut Frame),
}

fn push<T>(list: &mut Vec<T>, item: T) -> FrameResult<()> {
    list.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    list.push(item);
    Ok(())
}

unsafe fn destroy(root: *mut Frame, allocator: *mut c_void) -> FrameResult<()> {
    // ID3DXAllocateHierarchy does not inherit IUnknown.
    let destroy_frame = method(allocator, 2)?;
    let mut destroy_mesh = None;
    // Build the release order before making any edits. Detect cycles and
    // shared ownership, and never follow a link after a callback can free it.
    enum Step {
        Siblings(*mut Frame, *mut Frame),
        Finish(*mut Frame),
    }
    let mut stack = Vec::new();
    let mut plan = Vec::new();
    let mut seen = HashSet::new();
    claim(&mut seen, root)?;
    push(
        &mut stack,
        Step::Siblings(root, addr_of!((*root).sibling).read_unaligned()),
    )?;
    while let Some(step) = stack.pop() {
        match step {
            Step::Siblings(head, sibling) => {
                // Wine unlinks each sibling in turn and visits the head last.
                let frame = if sibling.is_null() {
                    head
                } else {
                    claim(&mut seen, sibling)?;
                    let next = addr_of!((*sibling).sibling).read_unaligned();
                    push(
                        &mut plan,
                        Release::SetLink(addr_of_mut!((*head).sibling), next),
                    )?;
                    if !next.is_null() {
                        push(
                            &mut plan,
                            Release::SetLink(addr_of_mut!((*sibling).sibling), null_mut()),
                        )?;
                    }
                    push(&mut stack, Step::Siblings(head, next))?;
                    sibling
                };
                push(&mut stack, Step::Finish(frame))?;
                let child = addr_of!((*frame).child).read_unaligned();
                if !child.is_null() {
                    claim(&mut seen, child)?;
                    push(
                        &mut stack,
                        Step::Siblings(child, addr_of!((*child).sibling).read_unaligned()),
                    )?;
                }
            }
            Step::Finish(frame) => {
                let child = addr_of_mut!((*frame).child);
                if !child.read_unaligned().is_null() {
                    push(&mut plan, Release::SetLink(child, null_mut()))?;
                }
                containers(frame, &mut seen, |mesh| {
                    if destroy_mesh.is_none() {
                        destroy_mesh = Some(method(allocator, 3)?);
                    }
                    push(&mut plan, Release::Mesh(mesh))
                })?;
                push(&mut plan, Release::Frame(frame))?;
            }
        }
    }
    for item in &plan {
        if let Release::SetLink(link, _) = item {
            check(*link, true)?;
        }
    }
    for item in plan {
        match item {
            Release::SetLink(link, value) => {
                check(link, true)?;
                link.write_unaligned(value);
            }
            Release::Mesh(mesh) => invoke(
                destroy_mesh.ok_or(D3DERR_INVALIDCALL)?,
                allocator,
                mesh as u64,
                0,
            )?,
            Release::Frame(frame) => invoke(destroy_frame, allocator, frame as u64, 0)?,
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn D3DXFrameDestroy(
    root: *mut c_void,
    allocator: *mut c_void,
) -> HRESULT {
    destroy(root.cast(), allocator).err().unwrap_or(S_OK)
}

unsafe fn sphere(root: *mut Frame, center: *mut D3DXVECTOR3, radius: *mut f32) -> FrameResult<()> {
    check(center, true)?;
    check(radius, true)?;
    // Snapshot hierarchy links and transforms before calling any guest
    // mesh methods. A cyclic or malformed tree must not lock any buffers.
    let mut frames = HashSet::new();
    let mut meshes = HashSet::new();
    let mut plan = Vec::new();
    walk(
        root,
        D3DXMATRIX::identity(),
        &mut frames,
        |frame, parent| {
            // D3DX uses row vectors. Siblings share their parent's transform.
            let local = addr_of!((*frame).matrix).read_unaligned();
            let world = math::mat_mul_val(&local, &parent);
            if world.m.iter().flatten().any(|x| !x.is_finite()) {
                crate::report_boundary_nan(
                    "D3DXFrameCalculateBoundingSphere",
                    frame as usize,
                    size_of::<Frame>(),
                    "non-finite transform",
                );
                return Err(D3DERR_INVALIDCALL);
            }
            containers(frame, &mut meshes, |container| {
                let mesh = addr_of!((*container).mesh).read_unaligned();
                if mesh.is_null() {
                    return Err(D3DERR_INVALIDCALL);
                }
                let patch = match addr_of!((*container).kind).read_unaligned() {
                    1 | 2 => false, // Mesh or PMesh
                    3 => true,
                    _ => return Err(D3DERR_INVALIDCALL),
                };
                push(&mut plan, (frame, world, mesh, patch))
            })?;
            Ok(Some(world))
        },
    )?;
    if !frames.is_disjoint(&meshes) {
        return Err(D3DERR_INVALIDCALL);
    }

    let mut positions = Vec::new();
    for (frame, world, mesh, patch) in plan {
        let mut points = if patch {
            mesh_cpu::patch_mesh_positions(mesh)?
        } else {
            mesh_cpu::mesh_positions(mesh)?
        };
        for point in &mut points {
            let local = *point;
            math::vec3_transform_coord(point, &local, &world);
            if !point.x.is_finite() || !point.y.is_finite() || !point.z.is_finite() {
                crate::report_boundary_nan(
                    "D3DXFrameCalculateBoundingSphere",
                    frame as usize,
                    size_of::<Frame>(),
                    "non-finite transformed vertex",
                );
                return Err(D3DERR_INVALIDCALL);
            }
        }
        if positions.is_empty() {
            positions = points;
        } else {
            positions
                .try_reserve(points.len())
                .map_err(|_| E_OUTOFMEMORY)?;
            positions.append(&mut points);
        }
    }
    let count = u32::try_from(positions.len()).map_err(|_| E_OUTOFMEMORY)?;
    let mut c = D3DXVECTOR3::default();
    let mut r = 0.0f32;
    let hr = math::compute_bounding_sphere(
        positions.as_ptr(),
        count,
        size_of::<D3DXVECTOR3>() as u32,
        &mut c,
        &mut r,
    );
    if hr < 0 {
        return Err(hr);
    }
    if !c.x.is_finite() || !c.y.is_finite() || !c.z.is_finite() || !r.is_finite() {
        crate::report_boundary_nan(
            "D3DXFrameCalculateBoundingSphere",
            root as usize,
            size_of::<Frame>(),
            "non-finite bounding sphere",
        );
        return Err(D3DERR_INVALIDCALL);
    }
    check(center, true)?;
    check(radius, true)?;
    center.write_unaligned(c);
    radius.write_unaligned(r);
    Ok(())
}

pub unsafe extern "win64" fn D3DXFrameCalculateBoundingSphere(
    root: *const c_void,
    center: *mut D3DXVECTOR3,
    radius: *mut f32,
) -> HRESULT {
    sphere(root.cast_mut().cast(), center, radius)
        .err()
        .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::register_vtable;
    use crate::misc::d3d9::D3DVERTEXELEMENT9 as Element;
    use crate::types::E_FAIL;
    use std::ptr::null;

    #[test]
    fn bound_for_each_d3dx9_version() {
        let exports = [
            ("D3DXFrameFind", D3DXFrameFind as *const ()),
            ("D3DXFrameAppendChild", D3DXFrameAppendChild as *const ()),
            (
                "D3DXFrameNumNamedMatrices",
                D3DXFrameNumNamedMatrices as *const (),
            ),
            (
                "D3DXFrameRegisterNamedMatrices",
                D3DXFrameRegisterNamedMatrices as *const (),
            ),
            (
                "D3DXFrameCalculateBoundingSphere",
                D3DXFrameCalculateBoundingSphere as *const (),
            ),
            ("D3DXFrameDestroy", D3DXFrameDestroy as *const ()),
        ];
        for version in 24..=43 {
            let dll = format!("d3dx9_{version}.dll");
            for (name, ptr) in exports {
                assert_eq!(crate::lookup(&dll, name), Some(ptr), "{dll}!{name}");
            }
        }
        unsafe {
            let count: unsafe extern "win64" fn(*const c_void) -> u32 = std::mem::transmute(
                crate::lookup("d3dx9_24", "D3DXFrameNumNamedMatrices").unwrap(),
            );
            let root = Frame {
                name: b"named\0".as_ptr(),
                ..Frame::default()
            };
            assert_eq!(count(addr_of!(root).cast()), 1);
        }
    }

    #[test]
    fn unaligned_find_uses_raw_names_and_breadth_first_order() {
        unsafe {
            let mut data = [0xabu8; 2 + 5 * size_of::<Frame>()];
            let root = data.as_mut_ptr().add(1).cast::<Frame>();
            let (sibling, first, grandchild, second) =
                (root.add(1), root.add(2), root.add(3), root.add(4));
            let same = b"Same\0".as_ptr();
            let raw = b"\xff\0".as_ptr();
            root.write_unaligned(Frame {
                sibling,
                ..Frame::default()
            });
            sibling.write_unaligned(Frame {
                name: same,
                child: second,
                ..Frame::default()
            });
            first.write_unaligned(Frame {
                name: same,
                child: grandchild,
                ..Frame::default()
            });
            grandchild.write_unaligned(Frame {
                name: raw,
                ..Frame::default()
            });
            second.write_unaligned(Frame {
                name: raw,
                ..Frame::default()
            });
            let r = root.cast();
            assert_eq!(D3DXFrameAppendChild(r, first.cast()), S_OK);
            assert_eq!(D3DXFrameFind(r, null()), r);
            assert_eq!(D3DXFrameFind(r, same), sibling.cast());
            assert_eq!(D3DXFrameFind(r, raw), second.cast());
            assert!(D3DXFrameFind(r, b"same\0".as_ptr()).is_null());
            assert!(D3DXFrameFind(r, b"\xfe\0".as_ptr()).is_null());
            assert_eq!(D3DXFrameNumNamedMatrices(r), 4);
            let mut extra = Frame {
                name: b"\0".as_ptr(),
                ..Frame::default()
            };
            let e = addr_of_mut!(extra);
            assert_eq!(D3DXFrameAppendChild(r, e.cast()), S_OK);
            assert_eq!(root.read_unaligned().child, first);
            assert_eq!(first.read_unaligned().sibling, e);
            assert_eq!(D3DXFrameFind(r, extra.name), e.cast());
            assert_eq!(D3DXFrameNumNamedMatrices(r), 5);
            assert_eq!(D3DXFrameAppendChild(r, first.cast()), D3DERR_INVALIDCALL);
            assert_eq!(D3DXFrameAppendChild(e.cast(), r), D3DERR_INVALIDCALL);
            assert!(extra.child.is_null());
            addr_of_mut!((*e).child).write_unaligned(root);
            assert_eq!(D3DXFrameNumNamedMatrices(r), 0);
            assert!(D3DXFrameFind(r, b"absent\0".as_ptr()).is_null());
            assert_eq!((data[0], data[data.len() - 1]), (0xab, 0xab));
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Calls {
        vtable: *const usize,
        values: [(u64, u64); 8],
        count: usize,
        fail_at: usize,
    }

    // Match call_guest8's native fallback ABI exactly, including the two
    // stack arguments for RegisterAnimationOutput on Win64.
    unsafe extern "win64" fn record(
        this: u64,
        a: u64,
        b: u64,
        scale: u64,
        rotation: u64,
        translation: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ptr = this as *mut Calls;
        let mut calls = ptr.read_unaligned();
        if scale | rotation | translation != 0 || calls.count >= calls.values.len() {
            return D3DERR_INVALIDCALL as u64;
        }
        calls.values[calls.count] = (a, b);
        calls.count += 1;
        ptr.write_unaligned(calls);
        if calls.count == calls.fail_at {
            E_FAIL as u64
        } else {
            1
        } // S_FALSE still succeeds.
    }

    #[test]
    fn register_passes_live_matrices_and_propagates_failures() {
        unsafe {
            let mut table = [0usize; 8];
            table[7] = record as *const () as usize;
            let table = register_vtable(table);
            let mut calls = Calls {
                vtable: table.as_ptr(),
                ..Calls::default()
            };
            let ctrl = addr_of_mut!(calls).cast();
            let mut child = Frame {
                name: b"\0".as_ptr(),
                ..Frame::default()
            };
            let mut middle = Frame {
                child: addr_of_mut!(child),
                ..Frame::default()
            };
            let mut root = Frame {
                name: b"top\0".as_ptr(),
                child: addr_of_mut!(middle),
                ..Frame::default()
            };
            let r = addr_of_mut!(root).cast();
            assert_eq!(D3DXFrameRegisterNamedMatrices(r, ctrl), S_OK);
            assert_eq!(calls.count, 2);
            assert_eq!(
                calls.values[0],
                (root.name as u64, addr_of!(root.matrix) as u64)
            );
            assert_eq!(
                calls.values[1],
                (child.name as u64, addr_of!(child.matrix) as u64)
            );
            (calls.values[1].1 as *mut f32).write_unaligned(7.0);
            assert_eq!(child.matrix.m[0][0], 7.0);
            calls.fail_at = 3;
            assert_eq!(D3DXFrameRegisterNamedMatrices(r, ctrl), E_FAIL);
            assert_eq!(calls.count, 3);
            addr_of_mut!(child.sibling).write_unaligned(addr_of_mut!(root));
            assert_eq!(D3DXFrameRegisterNamedMatrices(r, ctrl), D3DERR_INVALIDCALL);
            assert_eq!(calls.count, 3);
        }
    }

    #[test]
    fn destroy_is_siblings_then_children_then_meshes_then_head() {
        unsafe {
            let entry = record as *const () as usize;
            let table = register_vtable([0, 0, entry, entry]);
            let mut calls = Calls {
                vtable: table.as_ptr(),
                ..Calls::default()
            };
            let alloc = addr_of_mut!(calls).cast();
            let mut frames = [Frame::default(); 5];
            let f = frames.as_mut_ptr();
            let mut nodes = [Container::default(); 2];
            let m = nodes.as_mut_ptr();
            frames[0].sibling = f.add(1);
            frames[1].sibling = f.add(2);
            frames[1].child = f.add(3);
            frames[0].child = f.add(4);
            frames[0].meshes = m;
            addr_of_mut!((*m).next).write_unaligned(m.add(1));
            addr_of_mut!((*m.add(1)).next).write_unaligned(m);
            assert_eq!(D3DXFrameDestroy(f.cast(), alloc), D3DERR_INVALIDCALL);
            assert_eq!(calls.count, 0);
            assert_eq!(frames[0].sibling, f.add(1));
            addr_of_mut!((*m.add(1)).next).write_unaligned(null_mut());
            frames[2].meshes = m;
            assert_eq!(D3DXFrameDestroy(f.cast(), alloc), D3DERR_INVALIDCALL);
            assert_eq!(calls.count, 0);
            frames[2].meshes = null_mut();
            assert_eq!(D3DXFrameDestroy(f.cast(), alloc), S_OK);
            let expected = [
                f.add(3),
                f.add(1),
                f.add(2),
                f.add(4),
                m.cast(),
                m.add(1).cast(),
                f,
            ];
            assert_eq!(calls.count, expected.len());
            for (i, ptr) in expected.into_iter().enumerate() {
                assert_eq!(calls.values[i], (ptr as u64, 0));
            }
            assert!(frames
                .iter()
                .all(|f| f.sibling.is_null() && f.child.is_null()));
            calls.count = 0;
            calls.fail_at = 1;
            assert_eq!(D3DXFrameDestroy(f.cast(), alloc), E_FAIL);
            assert_eq!(calls.count, 1);
            assert_eq!(calls.values[0].0, m as u64);
        }
    }

    #[test]
    fn invalid_addresses_and_missing_slots_are_rejected() {
        unsafe {
            let bad = usize::MAX as *mut c_void;
            let mut frame = Frame::default();
            let r = addr_of_mut!(frame).cast();
            let table = [0usize; 8];
            let mut vtable = table.as_ptr();
            let object = addr_of_mut!(vtable).cast();
            assert_eq!(D3DXFrameNumNamedMatrices(null()), 0);
            assert!(D3DXFrameFind(null(), null()).is_null());
            assert!(D3DXFrameFind(bad, null()).is_null());
            assert!(D3DXFrameFind(r, bad.cast()).is_null());
            let other = Frame {
                name: bad.cast(),
                child: r.cast(),
                ..Frame::default()
            };
            assert_eq!(D3DXFrameFind(addr_of!(other).cast(), null()), r);
            assert_eq!(D3DXFrameAppendChild(r, null()), D3DERR_INVALIDCALL);
            assert_eq!(D3DXFrameAppendChild(r, bad), D3DERR_INVALIDCALL);
            assert_eq!(D3DXFrameDestroy(r, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(D3DXFrameDestroy(r, object), D3DERR_INVALIDCALL);
            assert_eq!(
                D3DXFrameRegisterNamedMatrices(r, object),
                D3DERR_INVALIDCALL
            );
            let mut center = D3DXVECTOR3::default();
            let mut radius = -1.0;
            assert_eq!(
                D3DXFrameCalculateBoundingSphere(r, &mut center, &mut radius),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXFrameCalculateBoundingSphere(r, null_mut(), &mut radius),
                D3DERR_INVALIDCALL
            );
            assert_eq!(radius, -1.0);
        }
    }

    // Use the real ID3DXBaseMesh and ID3DXPatchMesh slot layouts, with a
    // single stream whose positions are preceded by four bytes of padding.
    #[repr(C)]
    struct SphereMesh {
        table: *const usize,
        locks: u32,
        unlocks: u32,
        fail_unlock: bool,
    }

    unsafe extern "win64" fn unlock(
        this: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let mesh = &mut *(this as *mut SphereMesh);
        mesh.unlocks += 1;
        if mesh.fail_unlock {
            E_FAIL as u32 as u64
        } else {
            0
        }
    }

    unsafe extern "win64" fn mesh_method(
        this: u64,
        a: u64,
        b: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if a == 0 {
            return 2;
        } // GetNumVertices
        if a == 0x10 && b != 0 {
            (*(this as *mut SphereMesh)).locks += 1;
            static VERTICES: [[f32; 4]; 2] = [[77.0, -1.0, 0.0, 0.0], [77.0, 1.0, 0.0, 0.0]];
            (b as *mut *const f32).write_unaligned(VERTICES.as_ptr().cast());
            return 0;
        }
        let out = a as *mut Element;
        out.write_unaligned(Element {
            offset: 4,
            elem_type: 2,
            ..Element::default()
        });
        out.add(1).write_unaligned(Element {
            stream: 0xff,
            elem_type: 17,
            ..Element::default()
        });
        0
    }

    unsafe extern "win64" fn stride(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        16
    }

    #[test]
    fn sphere_transforms_all_meshes_and_preserves_outputs_on_failure() {
        unsafe {
            let entry = mesh_method as *const () as usize;
            let mut table = [0usize; 17];
            for slot in [4, 5, 7, 12, 15] {
                table[slot] = entry;
            }
            for slot in [13, 16] {
                table[slot] = unlock as *const () as usize;
            }
            table[8] = stride as *const () as usize;
            let table = register_vtable(table);
            let mut mock = SphereMesh {
                table: table.as_ptr(),
                locks: 0,
                unlocks: 0,
                fail_unlock: false,
            };
            let mesh = addr_of_mut!(mock).cast();
            let mut base = Container {
                kind: 1,
                mesh,
                ..Container::default()
            };
            let mut progressive = Container {
                kind: 2,
                mesh,
                ..Container::default()
            };
            let mut patch = Container {
                kind: 3,
                mesh,
                ..Container::default()
            };
            base.next = addr_of_mut!(progressive);
            let mut second = Frame {
                matrix: math::mat_translation_val(6.0, 0.0, 0.0),
                meshes: addr_of_mut!(patch),
                ..Frame::default()
            };
            let mut first = Frame {
                matrix: math::mat_scaling_val(2.0, 1.0, 1.0),
                meshes: addr_of_mut!(base),
                sibling: addr_of_mut!(second),
                ..Frame::default()
            };
            let root = Frame {
                matrix: math::mat_translation_val(10.0, 3.0, -5.0),
                child: addr_of_mut!(first),
                ..Frame::default()
            };
            let r = addr_of!(root).cast();
            let mut out = [0xabu8; 18];
            let center = out.as_mut_ptr().add(1).cast::<D3DXVECTOR3>();
            let radius = out.as_mut_ptr().add(13).cast::<f32>();
            assert_eq!(D3DXFrameCalculateBoundingSphere(r, center, radius), S_OK);
            assert_eq!(
                center.read_unaligned(),
                D3DXVECTOR3 {
                    x: 12.0,
                    y: 3.0,
                    z: -5.0
                }
            );
            assert_eq!(radius.read_unaligned(), 5.0);
            assert_eq!((out[0], out[17]), (0xab, 0xab));
            let previous = out;
            assert_eq!((mock.locks, mock.unlocks), (3, 3));
            addr_of_mut!(mock.fail_unlock).write_unaligned(true);
            assert_eq!(D3DXFrameCalculateBoundingSphere(r, center, radius), E_FAIL);
            assert_eq!((mock.locks, mock.unlocks), (4, 4));
            assert_eq!(out, previous);
            addr_of_mut!(patch.kind).write_unaligned(99);
            assert_eq!(
                D3DXFrameCalculateBoundingSphere(r, center, radius),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, previous);
            assert_eq!((mock.locks, mock.unlocks), (4, 4));
        }
    }
}
