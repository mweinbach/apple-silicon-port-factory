//! Vulkan `VK_KHR_acceleration_structure`, `VK_KHR_ray_query`, and
//! `VK_KHR_deferred_host_operations` on Metal 4.
//!
//! Uses `dxil-metal`'s `spirv_metal::extensions::query` ABI:
//! - Each TLAS owns a resident 64+4N-byte `StorageModeShared` header buffer
//!   containing `[tlas_gpu_resource_id, sbt_offsets_ptr, reserved[48], sbt_offsets[N]]`.
//! - Each BLAS reports its `MTLAccelerationStructure::gpuResourceID()` as its
//!   `VkDeviceAddress` and is encoded directly into `MTLIndirectAccelerationStructureInstanceDescriptor`
//!   via `query::Instance::metal_descriptor()` (column-major transform layout).

use crate::format::vk_format_to_mtl_attribute;
use crate::resource::VkBufferObj;
use crate::vk::*;
use dxil_metal::spirv_metal::extensions::query as rq;
use metal_core::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSArray;
use objc2_metal::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

pub const MIN_SCRATCH_ALIGNMENT: u64 = 256;

#[inline]
fn buf_range(addr: u64, length: u64) -> MTL4BufferRange {
    MTL4BufferRange {
        bufferAddress: addr,
        length,
    }
}

fn mtl_usage(flags: VkFlags) -> MTLAccelerationStructureUsage {
    let mut u = MTLAccelerationStructureUsage::None;
    if flags & VK_BUILD_ACCELERATION_STRUCTURE_ALLOW_UPDATE_BIT_KHR != 0 {
        u |= MTLAccelerationStructureUsage::Refit;
    }
    if flags & VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_BUILD_BIT_KHR != 0 {
        u |= MTLAccelerationStructureUsage::PreferFastBuild;
    }
    if flags & VK_BUILD_ACCELERATION_STRUCTURE_ALLOW_COMPACTION_BIT_KHR != 0 {
        u |= MTLAccelerationStructureUsage::ExtendedLimits;
    }
    u
}

pub fn mtl_resource_id(as_obj: &ProtocolObject<dyn MTLAccelerationStructure>) -> u64 {
    unsafe { std::mem::transmute::<MTLResourceID, u64>(as_obj.gpuResourceID()) }
}

pub struct VkAccelerationStructureObj {
    dev: &'static Device,
    pub ty: u32,
    pub mtl: Retained<ProtocolObject<dyn MTLAccelerationStructure>>,
    pub resource_id: u64,
    /// Resident `PFAccelerationStructure` header + SBT offset array for TLASes.
    /// Stable `gpuAddress` returned by `vkGetAccelerationStructureDeviceAddressKHR`.
    pub header: Option<Retained<ProtocolObject<dyn MTLBuffer>>>,
    /// Retains the BLASes referenced by the most recent TLAS build.
    referenced_blases: Mutex<Vec<Arc<VkAccelerationStructureObj>>>,
}

unsafe impl Send for VkAccelerationStructureObj {}
unsafe impl Sync for VkAccelerationStructureObj {}

impl VkAccelerationStructureObj {
    pub fn new(dev: &'static Device, ty: u32, size: u64) -> Result<Self, VkResult> {
        if !dev.dev.supportsRaytracing() {
            return Err(VK_ERROR_FEATURE_NOT_PRESENT);
        }
        let alloc_size = size.max(256) as usize;
        let mtl = dev
            .dev
            .newAccelerationStructureWithSize(alloc_size)
            .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
        dev.add_resident(ProtocolObject::from_ref(&*mtl));
        let resource_id = mtl_resource_id(&mtl);
        let header = if ty == VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR
            || ty == VK_ACCELERATION_STRUCTURE_TYPE_GENERIC_KHR
        {
            let hlen = size.max(rq::HEADER_BYTES as u64).next_multiple_of(256) as usize;
            let buf = dev
                .dev
                .newBufferWithLength_options(hlen, MTLResourceOptions::StorageModeShared)
                .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
            unsafe {
                let slice =
                    std::slice::from_raw_parts_mut(buf.contents().as_ptr() as *mut u8, hlen);
                let _ = rq::encode_header(slice, buf.gpuAddress(), resource_id, &[]);
            }
            dev.add_resident(ProtocolObject::from_ref(&*buf));
            Some(buf)
        } else {
            None
        };
        Ok(Self {
            dev,
            ty,
            mtl,
            resource_id,
            header,
            referenced_blases: Mutex::new(Vec::new()),
        })
    }

    pub fn device_address(&self) -> u64 {
        if let Some(ref h) = self.header {
            h.gpuAddress()
        } else {
            self.resource_id
        }
    }

    pub fn header_gpu_address(&self) -> Option<u64> {
        self.header.as_ref().map(|h| h.gpuAddress())
    }

    pub fn set_referenced_blases(&self, blases: Vec<Arc<VkAccelerationStructureObj>>) {
        *self.referenced_blases.lock().unwrap() = blases;
    }
}

impl Drop for VkAccelerationStructureObj {
    fn drop(&mut self) {
        self.dev
            .remove_resident(ProtocolObject::from_ref(&*self.mtl));
        if let Some(ref h) = self.header {
            self.dev.remove_resident(ProtocolObject::from_ref(&**h));
        }
    }
}

pub struct VkDeferredOperationObj;

/// Lazily created zero-triangle dummy BLAS for inactive TLAS instances
/// (`accelerationStructureReference == 0`).
struct DummyBlas {
    _mtl: Retained<ProtocolObject<dyn MTLAccelerationStructure>>,
    resource_id: u64,
}
unsafe impl Send for DummyBlas {}
unsafe impl Sync for DummyBlas {}

static DUMMY_BLAS: OnceLock<Option<DummyBlas>> = OnceLock::new();

fn dummy_blas_id(dev: &'static Device) -> Result<u64, String> {
    let opt = DUMMY_BLAS.get_or_init(|| {
        let gt = MTL4AccelerationStructureTriangleGeometryDescriptor::new();
        gt.setVertexFormat(MTLAttributeFormat::Float3);
        unsafe {
            gt.setVertexStride(12);
            gt.setTriangleCount(0);
        }
        let gd: Retained<MTL4AccelerationStructureGeometryDescriptor> = Retained::into_super(gt);
        let p = MTL4PrimitiveAccelerationStructureDescriptor::new();
        p.setGeometryDescriptors(Some(&NSArray::from_retained_slice(&[gd])));
        let sizes = dev.dev.accelerationStructureSizesWithDescriptor(&p);
        let mtl = dev
            .dev
            .newAccelerationStructureWithSize(sizes.accelerationStructureSize.max(256))?;
        dev.add_resident(ProtocolObject::from_ref(&*mtl));
        let resource_id = mtl_resource_id(&mtl);
        Some(DummyBlas {
            _mtl: mtl,
            resource_id,
        })
    });
    opt.as_ref()
        .map(|d| d.resource_id)
        .ok_or_else(|| "failed to allocate dummy BLAS".into())
}

#[derive(Clone)]
pub enum RecordedGeometry {
    Triangles {
        flags: VkFlags,
        vertex_format: u32,
        vertex_addr: u64,
        vertex_stride: u64,
        max_vertex: u32,
        index_type: u32,
        index_addr: u64,
        transform_addr: u64,
    },
    Aabbs {
        flags: VkFlags,
        data_addr: u64,
        stride: u64,
    },
    Instances {
        array_of_pointers: bool,
        data_addr: u64,
    },
}

#[derive(Clone)]
pub struct RecordedAsBuild {
    pub ty: u32,
    pub flags: VkFlags,
    pub mode: u32,
    pub src: Option<Arc<VkAccelerationStructureObj>>,
    pub dst: Arc<VkAccelerationStructureObj>,
    pub geometries: Vec<RecordedGeometry>,
    pub ranges: Vec<VkAccelerationStructureBuildRangeInfoKHR>,
    pub scratch_addr: u64,
    /// Snapshot of known buffers & BLASes for resolving TLAS `instances.data`.
    pub buffers: Vec<Arc<VkBufferObj>>,
    pub blases: HashMap<u64, Arc<VkAccelerationStructureObj>>,
}

pub unsafe fn read_geometries(
    info: &VkAccelerationStructureBuildGeometryInfoKHR,
) -> Result<Vec<RecordedGeometry>, String> {
    let mut out = Vec::with_capacity(info.geometry_count as usize);
    for i in 0..info.geometry_count as usize {
        let g = if !info.p_geometries.is_null() {
            rd(info.p_geometries.add(i))
        } else if !info.pp_geometries.is_null() {
            let p = rd(info.pp_geometries.add(i));
            if p.is_null() {
                return Err("null geometry pointer in acceleration structure build".into());
            }
            rd(p)
        } else {
            return Err("missing pGeometries/ppGeometries".into());
        };
        match g.geometry_type {
            VK_GEOMETRY_TYPE_TRIANGLES_KHR => {
                let t = g.geometry.triangles;
                out.push(RecordedGeometry::Triangles {
                    flags: g.flags,
                    vertex_format: t.vertex_format,
                    vertex_addr: t.vertex_data,
                    vertex_stride: t.vertex_stride,
                    max_vertex: t.max_vertex,
                    index_type: t.index_type,
                    index_addr: t.index_data,
                    transform_addr: t.transform_data,
                });
            }
            VK_GEOMETRY_TYPE_AABBS_KHR => {
                let a = g.geometry.aabbs;
                out.push(RecordedGeometry::Aabbs {
                    flags: g.flags,
                    data_addr: a.data,
                    stride: a.stride,
                });
            }
            VK_GEOMETRY_TYPE_INSTANCES_KHR => {
                let inst = g.geometry.instances;
                out.push(RecordedGeometry::Instances {
                    array_of_pointers: inst.array_of_pointers != 0,
                    data_addr: inst.data,
                });
            }
            other => return Err(format!("unsupported acceleration structure geometry type {other}")),
        }
    }
    Ok(out)
}

fn build_primitive_descriptor(
    flags: VkFlags,
    geometries: &[RecordedGeometry],
    counts: &[u32],
    ranges: Option<&[VkAccelerationStructureBuildRangeInfoKHR]>,
) -> Result<Retained<MTL4AccelerationStructureDescriptor>, String> {
    let mut list: Vec<Retained<MTL4AccelerationStructureGeometryDescriptor>> =
        Vec::with_capacity(geometries.len());
    for (i, g) in geometries.iter().enumerate() {
        let count = counts.get(i).copied().unwrap_or(0);
        let r = ranges.and_then(|rs| rs.get(i)).copied();
        let (gd, gflags): (Retained<MTL4AccelerationStructureGeometryDescriptor>, VkFlags) = match g
        {
            RecordedGeometry::Triangles {
                flags,
                vertex_format,
                vertex_addr,
                vertex_stride,
                max_vertex,
                index_type,
                index_addr,
                transform_addr,
            } => {
                let (fmt, elem) = vk_format_to_mtl_attribute(*vertex_format)
                    .ok_or_else(|| format!("unsupported BLAS vertex format {vertex_format}"))?;
                let idx_info = match *index_type {
                    VK_INDEX_TYPE_UINT16 => Some((MTLIndexType::UInt16, 2u64)),
                    VK_INDEX_TYPE_UINT32 => Some((MTLIndexType::UInt32, 4u64)),
                    VK_INDEX_TYPE_NONE_KHR => None,
                    other => return Err(format!("unsupported BLAS index type {other}")),
                };
                let gt = MTL4AccelerationStructureTriangleGeometryDescriptor::new();
                gt.setVertexFormat(fmt);
                unsafe {
                    gt.setVertexStride(*vertex_stride as usize);
                    gt.setTriangleCount(count as usize);
                }
                if let Some((ty, _)) = idx_info {
                    gt.setIndexType(ty);
                }
                if let Some(rr) = r {
                    if count > 0 {
                        let v_off = if idx_info.is_some() {
                            rr.first_vertex as u64 * *vertex_stride
                        } else {
                            rr.first_vertex as u64 * *vertex_stride + rr.primitive_offset as u64
                        };
                        let v_count = (*max_vertex as u64 + 1).max(if idx_info.is_none() {
                            count as u64 * 3
                        } else {
                            1
                        });
                        let v_len = (v_count.saturating_sub(1)) * *vertex_stride + elem;
                        unsafe {
                            gt.setVertexBuffer(buf_range(vertex_addr.wrapping_add(v_off), v_len));
                        }
                        if let Some((_, isz)) = idx_info {
                            let i_len = count as u64 * 3 * isz;
                            unsafe {
                                gt.setIndexBuffer(buf_range(
                                    index_addr.wrapping_add(rr.primitive_offset as u64),
                                    i_len,
                                ));
                            }
                        }
                        if *transform_addr != 0 {
                            gt.setTransformationMatrixBuffer(buf_range(
                                transform_addr.wrapping_add(rr.transform_offset as u64),
                                48,
                            ));
                            gt.setTransformationMatrixLayout(MTLMatrixLayout::RowMajor);
                        }
                    }
                }
                (Retained::into_super(gt), *flags)
            }
            RecordedGeometry::Aabbs {
                flags,
                data_addr,
                stride,
            } => {
                let ga = MTL4AccelerationStructureBoundingBoxGeometryDescriptor::new();
                unsafe {
                    ga.setBoundingBoxStride((*stride).max(24) as usize);
                    ga.setBoundingBoxCount(count as usize);
                }
                if let Some(rr) = r {
                    if count > 0 {
                        let len = (count as u64 - 1) * (*stride).max(24) + 24;
                        ga.setBoundingBoxBuffer(buf_range(
                            data_addr.wrapping_add(rr.primitive_offset as u64),
                            len,
                        ));
                    }
                }
                (Retained::into_super(ga), *flags)
            }
            RecordedGeometry::Instances { .. } => {
                return Err("instances geometry cannot be placed in a bottom-level AS".into());
            }
        };
        gd.setOpaque(gflags & VK_GEOMETRY_OPAQUE_BIT_KHR != 0);
        gd.setAllowDuplicateIntersectionFunctionInvocation(
            gflags & VK_GEOMETRY_NO_DUPLICATE_ANY_HIT_INVOCATION_BIT_KHR == 0,
        );
        list.push(gd);
    }
    let p = MTL4PrimitiveAccelerationStructureDescriptor::new();
    p.setGeometryDescriptors(Some(&NSArray::from_retained_slice(&list)));
    p.setUsage(mtl_usage(flags));
    Ok(Retained::into_super(p))
}

fn build_instance_descriptor(
    flags: VkFlags,
    count: u32,
    instances_addr: Option<u64>,
) -> Retained<MTL4AccelerationStructureDescriptor> {
    let t = MTL4InstanceAccelerationStructureDescriptor::new();
    unsafe {
        if let Some(addr) = instances_addr {
            t.setInstanceDescriptorBuffer(buf_range(addr, 72 * count as u64));
        }
        t.setInstanceDescriptorStride(72);
        t.setInstanceCount(count as usize);
    }
    t.setInstanceDescriptorType(MTLAccelerationStructureInstanceDescriptorType::Indirect);
    // query::Instance::metal_descriptor() writes column-major 4x3 transforms.
    t.setInstanceTransformationMatrixLayout(MTLMatrixLayout::ColumnMajor);
    t.setUsage(mtl_usage(flags));
    Retained::into_super(t)
}

pub fn build_sizes(
    dev: &Device,
    ty: u32,
    flags: VkFlags,
    geometries: &[RecordedGeometry],
    max_primitive_counts: &[u32],
) -> Result<(u64, u64, u64), String> {
    if !dev.dev.supportsRaytracing() {
        return Err("Metal ray tracing not supported on this device".into());
    }
    let (desc, min_as_size) = if ty == VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR {
        let total: u32 = max_primitive_counts
            .iter()
            .copied()
            .fold(0u32, u32::saturating_add);
        let hdr = rq::scene_bytes(total as usize).map_err(|e| e.to_string())? as u64;
        (build_instance_descriptor(flags, total, None), hdr)
    } else {
        (
            build_primitive_descriptor(flags, geometries, max_primitive_counts, None)?,
            256,
        )
    };
    let s = dev.dev.accelerationStructureSizesWithDescriptor(&desc);
    let as_size = (s.accelerationStructureSize as u64)
        .max(min_as_size)
        .next_multiple_of(256);
    let build_scratch = (s.buildScratchBufferSize as u64)
        .max(MIN_SCRATCH_ALIGNMENT)
        .next_multiple_of(MIN_SCRATCH_ALIGNMENT);
    let update_scratch = (s.refitScratchBufferSize as u64)
        .max(MIN_SCRATCH_ALIGNMENT)
        .next_multiple_of(MIN_SCRATCH_ALIGNMENT);
    Ok((as_size, update_scratch, build_scratch))
}

fn read_host_bytes_at(
    buffers: &[Arc<VkBufferObj>],
    addr: u64,
    len: usize,
) -> Result<Vec<u8>, String> {
    if len == 0 {
        return Ok(Vec::new());
    }
    for b in buffers {
        let Some(base) = b.gpu_address() else {
            continue;
        };
        if addr >= base && addr.checked_add(len as u64).is_some_and(|e| e <= base + b.size) {
            let Some(bound) = b.binding() else {
                continue;
            };
            if bound.mtl.storageMode() != MTLStorageMode::Shared {
                return Err(
                    "TLAS instance data buffer must use host-visible (StorageModeShared) memory"
                        .into(),
                );
            }
            let off = (bound.offset + (addr - base)) as usize;
            let mut out = vec![0u8; len];
            unsafe {
                std::ptr::copy_nonoverlapping(
                    (bound.mtl.contents().as_ptr() as *const u8).add(off),
                    out.as_mut_ptr(),
                    len,
                );
            }
            return Ok(out);
        }
    }
    Err(format!(
        "could not resolve host-visible VkBuffer containing TLAS instance address {addr:#x}"
    ))
}

pub fn prepare_build(
    dev: &'static Device,
    build: &RecordedAsBuild,
    mut alloc_scratch: impl FnMut(&[u8]) -> Result<u64, String>,
) -> Result<(Retained<MTL4AccelerationStructureDescriptor>, u64), String> {
    if build.ty == VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR {
        let mut rq_instances = Vec::new();
        let mut raw_words: Vec<u32> = Vec::new();
        let mut refs = Vec::new();
        for (i, g) in build.geometries.iter().enumerate() {
            let RecordedGeometry::Instances {
                array_of_pointers,
                data_addr,
            } = g
            else {
                return Err("non-instance geometry in top-level AS build".into());
            };
            let r = build.ranges.get(i).copied().unwrap_or(VkAccelerationStructureBuildRangeInfoKHR {
                primitive_count: 0,
                primitive_offset: 0,
                first_vertex: 0,
                transform_offset: 0,
            });
            let count = r.primitive_count as usize;
            if count == 0 {
                continue;
            }
            let base_addr = data_addr.wrapping_add(r.primitive_offset as u64);
            let inst_size = std::mem::size_of::<VkAccelerationStructureInstanceKHR>();
            let vk_instances: Vec<VkAccelerationStructureInstanceKHR> = if *array_of_pointers {
                let ptr_bytes = read_host_bytes_at(&build.buffers, base_addr, count * 8)?;
                let mut v = Vec::with_capacity(count);
                for chunk in ptr_bytes.chunks_exact(8) {
                    let p = u64::from_le_bytes(chunk.try_into().unwrap());
                    let b = read_host_bytes_at(&build.buffers, p, inst_size)?;
                    v.push(unsafe { rd(b.as_ptr() as *const VkAccelerationStructureInstanceKHR) });
                }
                v
            } else {
                let bytes = read_host_bytes_at(&build.buffers, base_addr, count * inst_size)?;
                bytes
                    .chunks_exact(inst_size)
                    .map(|c| unsafe { rd(c.as_ptr() as *const VkAccelerationStructureInstanceKHR) })
                    .collect()
            };
            for vi in vk_instances {
                let custom_index = vi.instance_custom_index_and_mask & 0x00ff_ffff;
                let mut mask = (vi.instance_custom_index_and_mask >> 24) as u8;
                let sbt_offset = vi.sbt_offset_and_flags & 0x00ff_ffff;
                let flags = vi.sbt_offset_and_flags >> 24;
                let blas_resource_id = if vi.acceleration_structure_reference == 0 {
                    mask = 0;
                    dummy_blas_id(dev)?
                } else if let Some(blas) = build.blases.get(&vi.acceleration_structure_reference) {
                    refs.push(Arc::clone(blas));
                    blas.resource_id
                } else {
                    vi.acceleration_structure_reference
                };
                let inst = rq::Instance {
                    transform: vi.transform,
                    custom_index,
                    mask,
                    flags,
                    sbt_offset,
                    blas_resource_id,
                };
                let words = inst.metal_descriptor().map_err(|e| e.to_string())?;
                raw_words.extend_from_slice(&words);
                rq_instances.push(inst);
            }
        }
        let header = build
            .dst
            .header
            .as_ref()
            .ok_or("TLAS missing header buffer")?;
        let needed = rq::scene_bytes(rq_instances.len()).map_err(|e| e.to_string())?;
        if header.length() < needed {
            return Err(format!(
                "TLAS header buffer too small ({} < {needed})",
                header.length()
            ));
        }
        unsafe {
            let slice = std::slice::from_raw_parts_mut(
                header.contents().as_ptr() as *mut u8,
                header.length(),
            );
            rq::encode_header(slice, header.gpuAddress(), build.dst.resource_id, &rq_instances)
                .map_err(|e| e.to_string())?;
        }
        build.dst.set_referenced_blases(refs);
        let raw_bytes: Vec<u8> = raw_words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let inst_addr = if raw_bytes.is_empty() {
            0
        } else {
            alloc_scratch(&raw_bytes)?
        };
        let desc = build_instance_descriptor(
            build.flags,
            rq_instances.len() as u32,
            (inst_addr != 0).then_some(inst_addr),
        );
        let s = dev.dev.accelerationStructureSizesWithDescriptor(&desc);
        let scratch_len = if build.mode == VK_BUILD_ACCELERATION_STRUCTURE_MODE_UPDATE_KHR {
            s.refitScratchBufferSize
        } else {
            s.buildScratchBufferSize
        }
        .max(MIN_SCRATCH_ALIGNMENT as usize) as u64;
        Ok((desc, scratch_len))
    } else {
        let counts: Vec<u32> = build.ranges.iter().map(|r| r.primitive_count).collect();
        let desc = build_primitive_descriptor(
            build.flags,
            &build.geometries,
            &counts,
            Some(&build.ranges),
        )?;
        let s = dev.dev.accelerationStructureSizesWithDescriptor(&desc);
        let scratch_len = if build.mode == VK_BUILD_ACCELERATION_STRUCTURE_MODE_UPDATE_KHR {
            s.refitScratchBufferSize
        } else {
            s.buildScratchBufferSize
        }
        .max(MIN_SCRATCH_ALIGNMENT as usize) as u64;
        Ok((desc, scratch_len))
    }
}
