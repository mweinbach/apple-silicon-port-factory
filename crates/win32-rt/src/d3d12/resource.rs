//! ID3D12Resource2 over `d3d12_metal::metal::resource::Resource`.

use super::com::*;
use super::tr::tr;
use super::failed;
use super::vtables::*;
use crate::types::*;
use d3d12_metal::metal::resource::Resource as MtlResource;
use d3d12_metal::types::{HeapProperties, ResourceDesc};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

pub struct Resource {
    pub r: Arc<MtlResource>,
    pub heap_flags: u32,
    pub initial_state: u32,
    maps: AtomicU32,
}

static CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for Resource {
    fn class() -> &'static Class {
        class_once(&CLASS, || Class {
            name: "ID3D12Resource2",
            vtbl: build_named::<Resource>(
                "ID3D12Resource2",
                ID3D12Resource2,
                &[
                    m!("Map" => map),
                    m!("Unmap" => unmap),
                    m!("GetDesc" => get_desc),
                    m!("GetDesc1" => get_desc1),
                    m!("GetGPUVirtualAddress" => get_gpu_virtual_address),
                    m!("GetHeapProperties" => get_heap_properties),
                    m!("SetName" => set_name_res),
                ],
            ),
            iids: &[IID_ID3D12Object, IID_ID3D12DeviceChild, IID_ID3D12Pageable, IID_ID3D12Resource, IID_ID3D12Resource1, IID_ID3D12Resource2],
        })
    }

    fn final_release(&self) {
        if d3d12_metal::metal::compat_async_replay() {
            super::cs::defer_gpu_drop_with(self.r.clone(), |r| r.retire_native_access());
        } else {
            self.r.retire_native_access();
            super::cs::defer_gpu_drop(self.r.clone());
        }
    }
}

pub type PR = *mut Obj<Resource>;

impl Resource {
    pub fn wrap(r: Arc<MtlResource>, heap_flags: u32, initial_state: u32) -> PR {
        r.register_ptr();
        Obj::new(Resource { r, heap_flags, initial_state, maps: AtomicU32::new(0) })
    }
}

/// The backend resource of an `ID3D12Resource*` we created (None for
/// foreign/NULL pointers).
pub unsafe fn from_ptr<'a>(p: *mut c_void) -> Option<&'a Resource> {
    Obj::<Resource>::from_iface(p).map(|o| &(*o).inner)
}

/// `CreateCommittedResource*` (heap flags, initial state and clear value
/// are recorded; textures start with undefined contents).
pub unsafe fn create_committed(
    props: *const HeapProperties,
    heap_flags: u32,
    desc: *const ResourceDesc,
    state: u32,
    _clear: *const d3d12_metal::types::ClearValue,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if props.is_null() || desc.is_null() {
        return failed!(E_INVALIDARG, "CreateCommittedResource: null heap properties / desc");
    }
    let (p, d) = (std::ptr::read_unaligned(props), std::ptr::read_unaligned(desc));
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    let scope = crate::hitch::Scope::enter(crate::hitch::ActKind::ResourceAlloc, d.Width);
    let r = match MtlResource::new_committed_default(&d, &p, "") {
        Ok(r) => r,
        Err(d3d12_metal::metal::resource::CreateError::OutOfMemory(e)) => return failed!(E_OUTOFMEMORY, "CreateCommittedResource({d:?}, {p:?}): {e}"),
        Err(e) => return failed!(E_INVALIDARG, "CreateCommittedResource({d:?}, {p:?}): {e:?}"),
    };
    let elapsed_ns = scope.elapsed_ns();
    drop(scope);
    let bytes = r.allocated_bytes();
    crate::hitch::record_resource_alloc(bytes, "CommittedResource", elapsed_ns);
    if out.is_null() {
        return S_FALSE;
    }
    log::trace!(target: "d3d", "CreateCommittedResource({d:?}, heap {}) va {:#x}", p.Type, r.gpu_va);
    let o = Resource::wrap(Arc::new(r), heap_flags, state);
    let hr = query_out_obj(o, riid, out);
    Obj::release(o);
    hr
}

unsafe extern "win64" fn set_name_res(this: PR, name: *const u16) -> HRESULT {
    let s = read_wstr(name);
    Obj::get(this).r.set_label(&s);
    set_name::<Resource>(this, name)
}

unsafe extern "win64" fn map(this: PR, sub: u32, _read: *const c_void, out: *mut *mut c_void) -> HRESULT {
    let r = Obj::get(this);
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if sub != 0 {
        return failed!(E_INVALIDARG, "ID3D12Resource::Map(subresource {sub}) of {:?}: only buffers are mappable", r.r.desc);
    }
    let Some(p) = r.r.cpu_ptr() else {
        return failed!(E_INVALIDARG, "ID3D12Resource::Map of a resource on a non-CPU-visible heap ({:?})", r.r.heap);
    };
    r.maps.fetch_add(1, Ordering::AcqRel);
    if r.r.heap.Type != d3d12_metal::types::heap_type::READBACK {
        super::tr::track_mapped(this as u64, p, r.r.desc.Width as usize);
    }
    if !out.is_null() {
        std::ptr::write_unaligned(out, p as *mut c_void);
    }
    S_OK
}

/// `written` = D3D12_RANGE (NULL = whole resource; Begin == End = nothing).
/// Persistently mapped upload buffers are not traced (no write tracking).
unsafe extern "win64" fn unmap(this: PR, _sub: u32, _written: *const c_void) {
    let r = Obj::get(this);
    tr!(
        let (b, e) = if _written.is_null() { (0usize, r.r.desc.Width as usize) } else { std::ptr::read_unaligned(_written as *const (usize, usize)) };
        let e = e.min(r.r.desc.Width as usize);
        let data: &[u8] = match r.r.cpu_ptr() { Some(p) if e > b => std::slice::from_raw_parts((p as *const u8).add(b), e - b), _ => &[] };
        Call::WriteResource { resource: this as u64, subresource: _sub, offset: b as u64, data }
    );
    if r.maps.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1)) == Ok(1) {
        super::tr::untrack(this as u64);
    }
}

unsafe extern "win64" fn get_desc(this: PR, ret: *mut ResourceDesc) -> *mut ResourceDesc {
    std::ptr::write_unaligned(ret, Obj::get(this).r.desc);
    ret
}

/// `D3D12_RESOURCE_DESC1` = DESC + SamplerFeedbackMipRegion (72 bytes).
#[repr(C)]
pub struct ResourceDesc1 {
    pub desc: ResourceDesc,
    pub mip_region: [u32; 3],
}

unsafe extern "win64" fn get_desc1(this: PR, ret: *mut ResourceDesc1) -> *mut ResourceDesc1 {
    std::ptr::write_unaligned(ret, ResourceDesc1 { desc: Obj::get(this).r.desc, mip_region: [0; 3] });
    ret
}

unsafe extern "win64" fn get_gpu_virtual_address(this: PR) -> u64 {
    Obj::get(this).r.gpu_va
}

unsafe extern "win64" fn get_heap_properties(this: PR, props: *mut HeapProperties, flags: *mut u32) -> HRESULT {
    let r = Obj::get(this);
    if !props.is_null() {
        let mut h = r.r.heap;
        h.CreationNodeMask = 1;
        h.VisibleNodeMask = 1;
        std::ptr::write_unaligned(props, h);
    }
    if !flags.is_null() {
        std::ptr::write_unaligned(flags, r.heap_flags);
    }
    S_OK
}

pub(crate) fn plain_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        vec![
            map as *const () as usize,
            unmap as *const () as usize,
            get_desc as *const () as usize,
            get_desc1 as *const () as usize,
            get_gpu_virtual_address as *const () as usize,
            get_heap_properties as *const () as usize,
            set_name_res as *const () as usize,
        ]
        .into_boxed_slice()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d3d12::{cmdlist, cs, descheap, heap, queue};
    use d3d12_metal::metal::queue::ListType;
    use d3d12_metal::types::{
        CommandQueueDesc, DescriptorHeapDesc, HeapDesc, HeapProperties, ResourceDesc,
        dim, heap_type, resource_flags,
    };

    #[test]
    fn placed_texture_residency_and_deferred_com_release_on_gpu() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        unsafe {
            let qd = CommandQueueDesc { Type: ListType::Direct as u32, Priority: 0, Flags: 0, NodeMask: 1 };
            let mut q_ptr = std::ptr::null_mut();
            assert_eq!(queue::create(&qd, &IID_ID3D12CommandQueue, &mut q_ptr), S_OK);
            let q_obj = Obj::<queue::CommandQueue>::from_iface(q_ptr).unwrap();

            let mut alloc_ptr = std::ptr::null_mut();
            assert_eq!(queue::create_allocator(ListType::Direct as u32, &IID_ID3D12CommandAllocator, &mut alloc_ptr), S_OK);

            let mut list_ptr = std::ptr::null_mut();
            assert_eq!(
                cmdlist::create(ListType::Direct as u32, alloc_ptr, std::ptr::null_mut(), &IID_ID3D12GraphicsCommandList, &mut list_ptr),
                S_OK
            );

            let hd = HeapDesc {
                SizeInBytes: 4 << 20,
                Properties: HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
                Alignment: 65536,
                Flags: 0x84,
            };
            let mut heap_ptr = std::ptr::null_mut();
            assert_eq!(heap::create_heap(&hd, &IID_ID3D12Heap, &mut heap_ptr), S_OK);

            let rd = ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: 480,
                Height: 270,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 54, // DXGI_FORMAT_R16_FLOAT
                SampleCount: 1,
                Flags: resource_flags::ALLOW_RENDER_TARGET,
                ..Default::default()
            };
            let mut tex_ptr = std::ptr::null_mut();
            assert_eq!(
                heap::create_placed_resource(heap_ptr, 0, &rd, 0, std::ptr::null(), &IID_ID3D12Resource, &mut tex_ptr),
                S_OK
            );

            let dhd = DescriptorHeapDesc { Type: 2 /* RTV */, NumDescriptors: 1, Flags: 0, NodeMask: 0 };
            let mut rtv_heap_ptr = std::ptr::null_mut();
            assert_eq!(descheap::create(&dhd, &IID_ID3D12DescriptorHeap, &mut rtv_heap_ptr), S_OK);
            let rtv_h = Obj::<descheap::DescriptorHeap>::from_iface(rtv_heap_ptr)
                .map(|o| Obj::get(o).h.cpu_base)
                .unwrap();
            descheap::create_render_target_view(std::ptr::null_mut(), tex_ptr, std::ptr::null(), rtv_h);

            // Record ClearRenderTargetView + Close + ExecuteCommandLists through the COM
            // vtables (exercising the async CS pipeline), then immediately Release every
            // COM object before flushing/waiting so `final_release` -> `cs::defer_gpu_drop`
            // keeps the placed texture, heap, descriptor heap, and allocator resident and
            // alive across encoding and GPU execution under `MTL_DEBUG_LAYER=1`.
            let list_vtbl = *(list_ptr as *const *const usize);
            let clear_slot = ID3D12GraphicsCommandList10
                .iter()
                .position(|&m| m == "ClearRenderTargetView")
                .unwrap();
            let close_slot = ID3D12GraphicsCommandList10
                .iter()
                .position(|&m| m == "Close")
                .unwrap();
            let clear_fn: unsafe extern "win64" fn(*mut c_void, usize, *const [f32; 4], u32, *const c_void) =
                std::mem::transmute(*list_vtbl.add(clear_slot));
            let close_fn: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*list_vtbl.add(close_slot));
            let color = [0.25f32, 0.5, 0.75, 1.0];
            clear_fn(list_ptr, rtv_h, &color, 0, std::ptr::null());
            assert_eq!(close_fn(list_ptr), S_OK);

            let q_vtbl = *(q_ptr as *const *const usize);
            let ecl_slot = ID3D12CommandQueue1
                .iter()
                .position(|&m| m == "ExecuteCommandLists")
                .unwrap();
            let ecl_fn: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void) =
                std::mem::transmute(*q_vtbl.add(ecl_slot));
            let lists = [list_ptr];
            ecl_fn(q_ptr, 1, lists.as_ptr());

            com_release(tex_ptr);
            com_release(heap_ptr);
            com_release(rtv_heap_ptr);
            com_release(list_ptr);
            com_release(alloc_ptr);

            cs::flush();
            Obj::get(q_obj).q.wait_idle();
            com_release(q_ptr);
        }
    }
}
