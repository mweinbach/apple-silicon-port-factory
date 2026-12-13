// SPDX-License-Identifier: LGPL-2.1-or-later
// ABI layouts checked against Wine 12.0-rc2 include/d3d10.idl
// (C) 2007 Andras Kovacs, include/d3dcommon.idl (C) 2010 Matteo Bruni,
// include/dxgiformat.idl (C) 2016 Józef Kucia, and include/d3dx10mesh.h
// (C) 2021 Nikolay Sivov for CodeWeavers. See LICENSE-LGPL-2.1.
//! ID3DX10Mesh device-side operations. All uploads and draws go through
//! the supplied ID3D10Device. The mesh owns the resulting buffers until
//! it replaces or discards them. The caller retains the device.
//! <https://learn.microsoft.com/windows/win32/direct3d10/id3dx10mesh>

use super::super::readback::Owned;
use super::check;
use crate::d3d11::types::{bind_flag, usage};
use crate::misc::d3d10core::{D3D10_BUFFER_DESC, D3D10_SUBRESOURCE_DATA};
use crate::misc::d3dx9_43::checked_method;
use crate::types::{E_FAIL, E_INVALIDARG, HRESULT};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of, addr_of_mut, null_mut};

type Object = *mut c_void;
type Hr<T = ()> = Result<T, HRESULT>;

const MAX_STREAMS: usize = 16; // D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT
const MAX_STRIDE: u32 = 2048; // D3D10_REQ_MULTI_ELEMENT_STRUCTURE_SIZE_IN_BYTES
const DXGI_FORMAT_R16_UINT: u32 = 57;
const DXGI_FORMAT_R32_UINT: u32 = 42;
const TRIANGLELIST: u32 = 4;
const TRIANGLELIST_ADJ: u32 = 12;

// The mesh snapshots its CPU data first, and publishes a completed set
// atomically. No half-built set can escape a failed CreateBuffer.
pub(super) struct Buffers {
    device: usize,
    vertices: Vec<(Owned, u32)>,
    index: Owned,
    index_count: u32,
    largest_index: u32,
    wide: bool,
    adjacent: bool,
}

// Like ComPtr, these handles own COM references and are accessed only
// through their Win64 methods. Draw and getters hold an Arc to the
// immutable set while a callback may replace the mesh's current set.
unsafe impl Send for Buffers {}
unsafe impl Sync for Buffers {}

unsafe fn method(device: Object, slot: usize) -> Hr<usize> {
    checked_method(device, slot).map_err(|_| E_INVALIDARG)
}

unsafe fn create(device: Object, create_buffer: usize, bytes: &[u8], bind: u32) -> Hr<Owned> {
    let desc = D3D10_BUFFER_DESC {
        byte_width: bytes.len() as u32,
        usage: usage::DEFAULT,
        bind_flags: bind,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let data = D3D10_SUBRESOURCE_DATA {
        sys_mem: bytes.as_ptr().cast(),
        sys_mem_pitch: 0,
        sys_mem_slice_pitch: 0,
    };
    let mut buffer = null_mut();
    let hr = crate::call_guest8(
        create_buffer,
        device as u64,
        addr_of!(desc) as u64,
        addr_of!(data) as u64,
        addr_of_mut!(buffer) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let result = Owned::take(buffer)?;
    // GetDeviceVertexBuffer/GetDeviceIndexBuffer each return a new
    // reference. Check both IUnknown methods before publishing a handle.
    checked_method(buffer, 1).map_err(|_| E_FAIL)?;
    Ok(result)
}

pub(super) unsafe fn commit(
    device: Object,
    vertices: &[Vec<u8>],
    indices: &[u8],
    wide: bool,
    adjacent: bool,
) -> Hr<Buffers> {
    let width = if wide { 4 } else { 2 };
    let group = if adjacent { 6 } else { 3 };
    if !(1..=MAX_STREAMS).contains(&vertices.len())
        || vertices
            .iter()
            .any(|v| v.is_empty() || u32::try_from(v.len()).is_err())
        || indices.is_empty()
        || u32::try_from(indices.len()).is_err()
        || !indices.len().is_multiple_of(width * group)
    {
        return Err(E_INVALIDARG);
    }
    let create_buffer = method(device, 71)?;
    let largest_index = indices
        .chunks_exact(width)
        .map(|v| {
            if wide {
                u32::from_le_bytes([v[0], v[1], v[2], v[3]])
            } else {
                u16::from_le_bytes([v[0], v[1]]) as u32
            }
        })
        .max()
        .ok_or(E_INVALIDARG)?;
    let mut streams = Vec::with_capacity(vertices.len());
    for data in vertices {
        let handle = create(device, create_buffer, data, bind_flag::VERTEX_BUFFER)?;
        streams.push((handle, data.len() as u32));
    }
    let index = create(device, create_buffer, indices, bind_flag::INDEX_BUFFER)?;
    Ok(Buffers {
        device: device as usize,
        vertices: streams,
        index,
        index_count: (indices.len() / width) as u32,
        largest_index,
        wide,
        adjacent,
    })
}

impl Buffers {
    fn writable(&self, out: *mut Object) -> Hr {
        check(out, 1, true).map_err(|_| E_INVALIDARG)?;
        // An overlapping output would destroy a retained COM interface
        // before its AddRef or the eventual Release callback.
        let aliases = |p: usize| (out as usize).abs_diff(p) < size_of::<Object>();
        if aliases(self.device)
            || aliases(self.index.object as usize)
            || self
                .vertices
                .iter()
                .any(|(v, _)| aliases(v.object as usize))
        {
            return Err(E_INVALIDARG);
        }
        Ok(())
    }

    pub(super) unsafe fn get(&self, vertex: Option<u32>, out: *mut Object) -> Hr {
        self.writable(out)?;
        out.write_unaligned(null_mut());
        let source = match vertex {
            Some(slot) => &self.vertices.get(slot as usize).ok_or(E_INVALIDARG)?.0,
            None => &self.index,
        };
        // An AddRef callback may reenter the mesh. Recheck guest output
        // memory and release the new reference on any subsequent failure.
        let retained = source.duplicate()?;
        self.writable(out)?;
        out.write_unaligned(retained.into_raw());
        Ok(())
    }

    pub(super) unsafe fn draw(
        &self,
        device: Object,
        strides: &[u32],
        ranges: &[(u32, u32)],
        instance: Option<(u32, u32)>,
    ) -> Hr {
        if device as usize != self.device
            || strides.len() != self.vertices.len()
            || ranges.is_empty()
        {
            return Err(E_INVALIDARG);
        }
        let group = if self.adjacent { 6 } else { 3 };
        for &(start, count) in ranges {
            if count == 0
                || !start.is_multiple_of(group)
                || !count.is_multiple_of(group)
                || start
                    .checked_add(count)
                    .is_none_or(|end| end > self.index_count)
            {
                return Err(E_INVALIDARG);
            }
        }
        let mut buffers = [null_mut(); MAX_STREAMS];
        let mut sizes = [0u32; MAX_STREAMS];
        let offsets = [0u32; MAX_STREAMS];
        let mut vertex_count = None;
        for (slot, ((buffer, bytes), &stride)) in self.vertices.iter().zip(strides).enumerate() {
            if !(1..=MAX_STRIDE).contains(&stride) || !bytes.is_multiple_of(stride) {
                return Err(E_INVALIDARG);
            }
            let count = bytes / stride;
            if count <= self.largest_index || vertex_count.is_some_and(|n| n != count) {
                return Err(E_INVALIDARG);
            }
            vertex_count = Some(count);
            buffers[slot] = buffer.object;
            sizes[slot] = stride;
        }

        // Resolve the entire path before changing IA state. Bind exactly
        // the mesh streams, leaving the application's instance slots alone.
        let vertex = method(device, 12)?;
        let index = method(device, 13)?;
        let topology = method(device, 18)?;
        let draw = method(device, if instance.is_some() { 14 } else { 8 })?;
        let format = if self.wide {
            DXGI_FORMAT_R32_UINT
        } else {
            DXGI_FORMAT_R16_UINT
        };
        let primitive = if self.adjacent {
            TRIANGLELIST_ADJ
        } else {
            TRIANGLELIST
        };
        let this = device as u64;
        crate::call_guest8(
            vertex,
            this,
            0,
            strides.len() as u64,
            buffers.as_ptr() as u64,
            sizes.as_ptr() as u64,
            offsets.as_ptr() as u64,
            0,
            0,
        );
        crate::call_guest8(
            index,
            this,
            self.index.object as u64,
            format as u64,
            0,
            0,
            0,
            0,
            0,
        );
        crate::call_guest8(topology, this, primitive as u64, 0, 0, 0, 0, 0, 0);
        for &(start, count) in ranges {
            if let Some((instances, first)) = instance {
                crate::call_guest8(
                    draw,
                    this,
                    count as u64,
                    instances as u64,
                    start as u64,
                    0,
                    first as u64,
                    0,
                    0,
                );
            } else {
                crate::call_guest8(draw, this, count as u64, start as u64, 0, 0, 0, 0, 0);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::register_vtable;
    use crate::types::{E_OUTOFMEMORY, S_OK};
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;

    #[derive(Debug, PartialEq)]
    enum Event {
        Vertex(u32, Vec<(usize, u32, u32)>),
        Index(usize, u32, u32),
        Topology(u32),
        Draw(u32, u32, i32, Option<(u32, u32)>),
        UploadFlags(HRESULT),
        Discarded {
            discard: HRESULT,
            getter: HRESULT,
            cleared: bool,
            mesh_refs: i32,
            device_refs: u32,
            buffer_refs: [u32; 2],
        },
    }

    #[repr(C)]
    struct Resource {
        table: Cell<*const usize>,
        invalidate_on_retain: Cell<bool>,
        refs: Cell<u32>,
        data: RefCell<Vec<u8>>,
        bind: Cell<u32>,
    }

    unsafe extern "win64" fn add_ref(this: *const Resource) -> u32 {
        let r = &*this;
        r.refs.set(r.refs.get() + 1);
        if r.invalidate_on_retain.replace(false) {
            r.table.set(std::ptr::null());
        }
        r.refs.get()
    }
    unsafe extern "win64" fn release(this: *const Resource) -> u32 {
        let r = &*this;
        r.refs.set(r.refs.get().wrapping_sub(1));
        r.refs.get()
    }

    #[repr(C)]
    struct Device {
        table: *const usize,
        slots: Box<[usize; 72]>,
        methods: Box<[usize; 3]>,
        buffers: [Resource; MAX_STREAMS + 1],
        calls: Cell<usize>,
        refs: Cell<u32>,
        live_mesh: Cell<Object>,
        fail: Cell<Option<usize>>,
        empty: Cell<bool>,
        events: RefCell<Vec<Event>>,
        // Simulate Discard(DEVICE_BUFFERS) during an IA callback.
        current: RefCell<Option<Arc<Buffers>>>,
    }

    unsafe extern "win64" fn retain_device(this: *const Device) -> u32 {
        let d = &*this;
        d.refs.set(d.refs.get() + 1);
        d.refs.get()
    }
    unsafe extern "win64" fn drop_device(this: *const Device) -> u32 {
        let d = &*this;
        d.refs.set(d.refs.get().wrapping_sub(1));
        d.refs.get()
    }

    // Only the all-integer methods used by this fixture take this path.
    unsafe fn mesh_call(mesh: Object, slot: usize, a: u64, b: u64) -> i32 {
        let Ok(entry) = checked_method(mesh, slot) else {
            return E_FAIL;
        };
        crate::call_guest8(entry, mesh as u64, a, b, 0, 0, 0, 0, 0) as i32
    }

    unsafe extern "win64" fn upload(
        this: *const Device,
        desc: *const D3D10_BUFFER_DESC,
        data: *const D3D10_SUBRESOURCE_DATA,
        out: *mut Object,
    ) -> HRESULT {
        let d = &*this;
        let mesh = d.live_mesh.get();
        if !mesh.is_null() {
            // Reenter GetFlags while CommitToDevice is inside CreateBuffer.
            let flags = mesh_call(mesh, 6, 0, 0);
            d.events.borrow_mut().push(Event::UploadFlags(flags));
        }
        let i = d.calls.get();
        d.calls.set(i + 1);
        if i >= d.buffers.len() || desc.is_null() || data.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(null_mut());
        if Some(i) == d.fail.get() {
            return if d.empty.get() { S_OK } else { E_OUTOFMEMORY };
        }
        let desc = desc.read_unaligned();
        let data = data.read_unaligned();
        if desc.byte_width == 0
            || desc.byte_width > 4096
            || desc.usage != 0
            || desc.cpu_access_flags != 0
            || desc.misc_flags != 0
            || data.sys_mem.is_null()
            || data.sys_mem_pitch != 0
            || data.sys_mem_slice_pitch != 0
        {
            return E_INVALIDARG;
        }
        let r = &d.buffers[i];
        r.data
            .borrow_mut()
            .extend_from_slice(std::slice::from_raw_parts(
                data.sys_mem.cast(),
                desc.byte_width as usize,
            ));
        r.bind.set(desc.bind_flags);
        r.refs.set(1);
        out.write_unaligned(std::ptr::from_ref(r).cast_mut().cast());
        S_OK
    }

    unsafe extern "win64" fn bind_vertices(
        this: *const Device,
        first: u32,
        count: u32,
        buffers: *const Object,
        strides: *const u32,
        offsets: *const u32,
    ) {
        let d = &*this;
        drop(d.current.take());
        let mut data = Vec::new();
        if count <= 16 && !buffers.is_null() && !strides.is_null() && !offsets.is_null() {
            for slot in 0..count as usize {
                data.push((
                    buffers.add(slot).read_unaligned() as usize,
                    strides.add(slot).read_unaligned(),
                    offsets.add(slot).read_unaligned(),
                ));
            }
        }
        d.events.borrow_mut().push(Event::Vertex(first, data));
    }
    unsafe extern "win64" fn bind_index(
        this: *const Device,
        buffer: Object,
        format: u32,
        offset: u32,
    ) {
        (*this)
            .events
            .borrow_mut()
            .push(Event::Index(buffer as usize, format, offset));
    }
    unsafe extern "win64" fn topology(this: *const Device, topo: u32) {
        (*this).events.borrow_mut().push(Event::Topology(topo));
    }
    unsafe extern "win64" fn indexed(this: *const Device, n: u32, start: u32, base: i32) {
        (*this)
            .events
            .borrow_mut()
            .push(Event::Draw(n, start, base, None));
        let d = &*this;
        let mesh = d.live_mesh.replace(null_mut());
        if !mesh.is_null() {
            // Detach the committed set and release the last public mesh
            // reference while DrawSubset still uses both buffers.
            let discard = mesh_call(mesh, 22, 16, 0);
            let mut output = mesh;
            let getter = mesh_call(mesh, 32, addr_of_mut!(output) as u64, 0);
            let mesh_refs = mesh_call(mesh, 2, 0, 0);
            d.events.borrow_mut().push(Event::Discarded {
                discard,
                getter,
                cleared: output.is_null(),
                mesh_refs,
                device_refs: d.refs.get(),
                buffer_refs: [d.buffers[0].refs.get(), d.buffers[1].refs.get()],
            });
        }
    }
    unsafe extern "win64" fn instanced(
        this: *const Device,
        n: u32,
        instances: u32,
        start: u32,
        base: i32,
        first: u32,
    ) {
        (*this)
            .events
            .borrow_mut()
            .push(Event::Draw(n, start, base, Some((instances, first))));
    }

    impl Device {
        fn new() -> Box<Self> {
            let mut slots = [0; 72];
            slots[1] = retain_device as *const () as usize;
            slots[2] = drop_device as *const () as usize;
            slots[71] = upload as *const () as usize;
            slots[12] = bind_vertices as *const () as usize;
            slots[13] = bind_index as *const () as usize;
            slots[18] = topology as *const () as usize;
            slots[8] = indexed as *const () as usize;
            slots[14] = instanced as *const () as usize;
            let slots = Box::new(register_vtable(slots));
            let methods = Box::new(register_vtable([
                0,
                add_ref as *const () as usize,
                release as *const () as usize,
            ]));
            Box::new(Self {
                table: slots.as_ptr(),
                buffers: std::array::from_fn(|_| Resource {
                    table: Cell::new(methods.as_ptr()),
                    invalidate_on_retain: Cell::default(),
                    refs: Cell::default(),
                    data: RefCell::default(),
                    bind: Cell::default(),
                }),
                slots,
                methods,
                calls: Cell::default(),
                refs: Cell::new(1),
                live_mesh: Cell::new(null_mut()),
                fail: Cell::default(),
                empty: Cell::default(),
                events: RefCell::default(),
                current: RefCell::default(),
            })
        }

        fn ptr(&self) -> Object {
            std::ptr::from_ref(self).cast_mut().cast()
        }
        fn address(&self, index: usize) -> usize {
            std::ptr::from_ref(&self.buffers[index]) as usize
        }
        fn balanced(&self) -> bool {
            self.buffers.iter().all(|r| r.refs.get() == 0)
        }
    }

    fn streams() -> [Vec<u8>; 2] {
        [(0..48).collect(), vec![0xc9; 32]]
    }
    fn indices(wide: bool, adjacent: bool) -> Vec<u8> {
        let words: &[u32] = if adjacent {
            &[0, 3, 1, 0, 2, 1, 1, 2, 3, 1, 2, 0]
        } else {
            &[0, 1, 2, 1, 3, 2]
        };
        if wide {
            words.iter().flat_map(|v| v.to_le_bytes()).collect()
        } else {
            words
                .iter()
                .flat_map(|&v| (v as u16).to_le_bytes())
                .collect()
        }
    }

    #[test]
    fn nested_discard_and_final_mesh_release_hold_device_and_buffers_through_draw() {
        let d = Device::new();
        // Win64 D3D10_INPUT_ELEMENT_DESC for one R32G32B32_FLOAT stream.
        let position = b"POSITION\0";
        let desc = [position.as_ptr() as u64, 6u64 << 32, 0, 0];
        let mut mesh = null_mut();
        let points = streams();
        let triangles = indices(true, false);
        let ids = [9u32, 9];
        unsafe {
            assert_eq!(
                super::super::D3DX10CreateMesh(
                    d.ptr(),
                    desc.as_ptr().cast(),
                    1,
                    position.as_ptr(),
                    4,
                    2,
                    1,
                    &mut mesh
                ),
                S_OK
            );
            assert_eq!(d.refs.get(), 2);
            d.live_mesh.set(mesh);
            assert_eq!(mesh_call(mesh, 8, 0, points[0].as_ptr() as u64), S_OK);
            assert_eq!(mesh_call(mesh, 10, triangles.as_ptr() as u64, 6), S_OK);
            assert_eq!(mesh_call(mesh, 12, ids.as_ptr() as u64, 0), S_OK);
            assert_eq!(mesh_call(mesh, 28, 0, 0), S_OK);
            assert_eq!(mesh_call(mesh, 29, 9, 0), S_OK);
        }
        assert!(d.live_mesh.get().is_null());
        assert_eq!(
            &*d.events.borrow(),
            &[
                Event::UploadFlags(1),
                Event::UploadFlags(1),
                Event::Vertex(0, vec![(d.address(0), 12, 0)]),
                Event::Index(d.address(1), 42, 0),
                Event::Topology(4),
                Event::Draw(6, 0, 0, None),
                Event::Discarded {
                    discard: S_OK,
                    getter: E_INVALIDARG,
                    cleared: true,
                    mesh_refs: 0,
                    device_refs: 2,
                    buffer_refs: [1, 1],
                },
            ]
        );
        assert_eq!(d.refs.get(), 1);
        assert!(d.balanced());
    }

    #[test]
    fn commit_and_draw_use_exact_stream_layout_topology_offsets_and_instance_arguments() {
        fn shared<T: Send + Sync>() {}
        shared::<Buffers>();
        for wide in [false, true] {
            for adjacent in [false, true] {
                let d = Device::new();
                let v = streams();
                let i = indices(wide, adjacent);
                let buffers = Arc::new(unsafe { commit(d.ptr(), &v, &i, wide, adjacent) }.unwrap());
                assert_eq!(d.calls.get(), 3);
                for (n, expected) in [&v[0], &v[1], &i].into_iter().enumerate() {
                    let r = &d.buffers[n];
                    assert_eq!(r.bind.get(), if n == 2 { 2 } else { 1 });
                    assert_eq!(&*r.data.borrow(), expected);
                    assert_eq!(r.refs.get(), 1);
                }
                let group = if adjacent { 6 } else { 3 };
                for instance in [None, Some((7, 19))] {
                    d.current.replace(Some(Arc::clone(&buffers)));
                    unsafe {
                        buffers.draw(d.ptr(), &[12, 8], &[(0, group), (group, group)], instance)
                    }
                    .unwrap();
                    assert!(d.current.borrow().is_none());
                    assert_eq!(Arc::strong_count(&buffers), 1);
                    assert_eq!(
                        d.events.take(),
                        [
                            Event::Vertex(0, vec![(d.address(0), 12, 0), (d.address(1), 8, 0)]),
                            Event::Index(d.address(2), if wide { 42 } else { 57 }, 0),
                            Event::Topology(if adjacent { 12 } else { 4 }),
                            Event::Draw(group, 0, 0, instance),
                            Event::Draw(group, group, 0, instance),
                        ]
                    );
                }
                drop(buffers);
                assert!(d.balanced());
            }
        }
    }

    #[test]
    fn getters_clear_invalid_streams_and_return_separate_owned_references() {
        let mut d = Device::new();
        unsafe {
            let buffers =
                commit(d.ptr(), &streams(), &indices(false, false), false, false).unwrap();
            let mut output = [0xccu8; 10];
            let out = output.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(buffers.get(Some(2), out), Err(E_INVALIDARG));
            assert!(out.read_unaligned().is_null());
            assert_eq!(buffers.get(None, null_mut()), Err(E_INVALIDARG));
            assert_eq!(buffers.get(Some(0), d.ptr().cast()), Err(E_INVALIDARG));
            for i in 0..3 {
                let overlapping = (d.address(i) + 1) as *mut Object;
                assert_eq!(buffers.get(None, overlapping), Err(E_INVALIDARG));
            }
            assert_eq!(
                buffers.get(None, std::ptr::without_provenance_mut(usize::MAX)),
                Err(E_INVALIDARG)
            );
            for (slot, n) in [(Some(0), 0), (Some(1), 1), (None, 2)] {
                buffers.get(slot, out).unwrap();
                assert_eq!(out.read_unaligned() as usize, d.address(n));
                assert_eq!(d.buffers[n].refs.get(), 2);
            }
            assert_eq!((output[0], output[9]), (0xcc, 0xcc));
            let add = std::mem::take(&mut d.methods[1]);
            assert_eq!(buffers.get(None, out), Err(E_INVALIDARG));
            assert!(out.read_unaligned().is_null());
            d.methods[1] = add;
            d.buffers[2].invalidate_on_retain.set(true);
            assert_eq!(buffers.get(None, out), Err(E_INVALIDARG));
            assert!(out.read_unaligned().is_null());
            assert_eq!(d.buffers[2].refs.get(), 2);
            d.buffers[2].table.set(d.methods.as_ptr());
            // A missing or replaced Release cannot accompany a detached
            // reference. The mesh still owns its original references.
            for invalid_release in [add, 0] {
                d.methods[2] = invalid_release;
                assert_eq!(buffers.get(None, out), Err(E_INVALIDARG));
                assert!(out.read_unaligned().is_null());
                assert_eq!(d.buffers[2].refs.get(), 2);
            }
            // Releases use the validated method captured at upload.
            drop(buffers);
            for r in &d.buffers[..3] {
                assert_eq!(r.refs.get(), 1);
                assert_eq!(release(r), 0);
            }
            assert!(d.balanced());
        }
    }

    #[test]
    fn failed_upload_and_missing_methods_release_partial_results() {
        for empty in [false, true] {
            for fail in 0..3 {
                let d = Device::new();
                d.fail.set(Some(fail));
                d.empty.set(empty);
                let result =
                    unsafe { commit(d.ptr(), &streams(), &indices(false, false), false, false) };
                assert_eq!(
                    result.err(),
                    Some(if empty { E_FAIL } else { E_OUTOFMEMORY })
                );
                assert_eq!(d.calls.get(), fail + 1);
                assert!(d.balanced());
            }
        }
        let mut d = Device::new();
        d.methods[1] = 0;
        assert_eq!(
            unsafe { commit(d.ptr(), &streams(), &indices(false, false), false, false) }.err(),
            Some(E_FAIL)
        );
        assert_eq!(d.calls.get(), 1);
        assert!(d.balanced());
    }

    #[test]
    fn malformed_inputs_and_missing_draw_slots_cannot_partially_bind() {
        let mut d = Device::new();
        let v = streams();
        let i = indices(false, false);
        unsafe {
            for (verts, idx) in [
                (&[][..], i.as_slice()),
                (&[Vec::new()][..], &i[..]),
                (&vec![vec![1]; 17][..], &i[..]),
                (&v[..], &[][..]),
                (&v[..], &i[1..]),
            ] {
                assert_eq!(
                    commit(d.ptr(), verts, idx, false, false).err(),
                    Some(E_INVALIDARG)
                );
            }
            assert_eq!(
                commit(null_mut(), &v, &i, false, false).err(),
                Some(E_INVALIDARG)
            );
            assert_eq!(d.calls.get(), 0);
            let b = commit(d.ptr(), &v, &i, false, false).unwrap();
            for strides in [&[][..], &[0, 8], &[12, 2049], &[5, 8], &[12, 4], &[24, 16]] {
                assert_eq!(b.draw(d.ptr(), strides, &[(0, 3)], None), Err(E_INVALIDARG));
            }
            for ranges in [
                &[][..],
                &[(0, 0)],
                &[(1, 3)],
                &[(0, 2)],
                &[(0, 3), (3, 6)],
                &[(u32::MAX, 3)],
            ] {
                assert_eq!(b.draw(d.ptr(), &[12, 8], ranges, None), Err(E_INVALIDARG));
            }
            assert_eq!(
                b.draw(null_mut(), &[12, 8], &[(0, 3)], None),
                Err(E_INVALIDARG)
            );
            for slot in [12, 13, 18, 8, 14] {
                let saved = std::mem::replace(&mut d.slots[slot], 0);
                let instance = (slot == 14).then_some((9, 2));
                assert_eq!(
                    b.draw(d.ptr(), &[12, 8], &[(0, 3)], instance),
                    Err(E_INVALIDARG)
                );
                d.slots[slot] = saved;
            }
            assert!(d.events.borrow().is_empty());
            drop(b);
            assert!(d.balanced());
        }
    }
}
