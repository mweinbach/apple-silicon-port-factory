// SPDX-License-Identifier: LGPL-2.1-or-later
// Interface layouts from Wine 12.0-rc2 include/d3dx9mesh.h (C) 2009 David Adam,
// 2010 Tony Wasserka, and include/d3d9.h and d3d9types.h (C) 2002-2003 Jason
// Edmeades and Raphael Junqueira, 2005 Oliver Stieber. See LICENSE-LGPL-2.1.
//! CPU storage for ID3DXPRTBuffer. Wine declares both factories as stubs.
//! <https://learn.microsoft.com/windows/win32/direct3d9/id3dxprtbuffer>
//!
//! Coefficients are contiguous in `[sample][channel][coefficient]` order.
//! Texture and mesh extraction use only caller-provided, lockable interfaces.

mod cluster;
mod compressed;
mod engine;
pub use cluster::{D3DXSHPRTCompSplitMeshSC, D3DXSHPRTCompSuperCluster};
pub use engine::D3DXCreatePRTEngine;
mod files;
mod pca;
use super::mesh_object::Interface as GutterHelper;
use super::requirements::{Channel, Format, MAX_LOCKED_BYTES};
use super::{
    checked_method, checked_range, math, mesh, mesh_object::MAX_BUFFER, D3DERR_INVALIDCALL,
};
use crate::com::{guid, name_iid, register_vtable_once, write_null_out, Guid, IID_IUnknown};
use crate::misc::d3d9::{D3DLOCKED_RECT, D3DSURFACE_DESC, D3DVERTEXELEMENT9 as Element};
use crate::types::{BOOL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
pub use compressed::D3DXCreatePRTCompBuffer;
pub use files::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

const IID_PRT_BUFFER: Guid = guid("f1827e47-00a8-49cd-908c-9d11955f8728");
type This = *mut c_void;
type PrtResult<T = ()> = Result<T, HRESULT>;

fn run(operation: impl FnOnce() -> PrtResult) -> HRESULT {
    operation().err().unwrap_or(S_OK)
}

#[derive(Clone, Copy)]
struct Shape {
    samples: u32,
    coeffs: u32,
    channels: u32,
    width: u32,
    height: u32,
}

impl Shape {
    fn is_texture(self) -> bool {
        self.width != 0
    }

    fn stride(self) -> usize {
        self.coeffs as usize * self.channels as usize
    }

    fn checked_count(self) -> PrtResult<usize> {
        if (self.width != 0 || self.height != 0)
            && self.width.checked_mul(self.height) != Some(self.samples)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        // Coefficients need not form a square for non-SH data such as LDPRT.
        if self.samples == 0 || self.coeffs == 0 || !matches!(self.channels, 1 | 3) {
            return Err(D3DERR_INVALIDCALL);
        }
        // Even a valid D3DX9 UINT can describe nearly 4 GiB. Apply the
        // same CPU allocation budget as the mesh helpers before growing
        // the backing vector or changing the current sample count.
        let bytes = self
            .samples
            .checked_mul(self.channels)
            .and_then(|v| v.checked_mul(self.coeffs))
            .and_then(|v| v.checked_mul(size_of::<f32>() as u32))
            .filter(|&n| n as usize <= MAX_BUFFER)
            .ok_or(E_OUTOFMEMORY)?;
        Ok(bytes as usize / size_of::<f32>())
    }

    fn resize(self, data: &mut Vec<f32>) -> PrtResult {
        let count = self.checked_count()?;
        data.try_reserve_exact(count.saturating_sub(data.len()))
            .map_err(|_| E_OUTOFMEMORY)?;
        data.resize(count, 0.);
        Ok(())
    }
}

#[derive(PartialEq)]
enum Access {
    Idle,
    Locked,
    Callback,
}

struct Buffer {
    shape: Shape,
    data: Vec<f32>,
    access: Access,
    // An ongoing EvalGH can keep the attachment alive across a reentrant
    // ReleaseGH without invoking guest AddRef under the buffer mutex.
    gutter: Option<Arc<GutterHelper>>,
}

// Keep the COM header separate from Rust-owned fields. A method called
// through an old or copied vtable must never interpret a guest address as
// a Mutex or a Vec. Only the public reference count lives in the registry.
struct Record {
    data: Mutex<Buffer>,
    // Keep the header allocated while a gutter Release can reenter.
    header: Box<usize>,
}

impl Record {
    fn address(&self) -> usize {
        std::ptr::from_ref(&*self.header) as usize
    }

    fn lock(&self) -> MutexGuard<'_, Buffer> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn validate_range(
        &self,
        buffer: &Buffer,
        ptr: *const u8,
        bytes: usize,
        write: bool,
    ) -> PrtResult {
        checked_range(ptr, bytes, write)?;
        let start = ptr as usize;
        let end = start.checked_add(bytes).ok_or(D3DERR_INVALIDCALL)?;
        let overlaps = |base: usize, len: usize| start < base.saturating_add(len) && base < end;
        if overlaps(self.address(), size_of::<usize>())
            || overlaps(vtable() as usize, 19 * size_of::<usize>())
            || overlaps(
                buffer.data.as_ptr() as usize,
                buffer.data.capacity() * size_of::<f32>(),
            )
        {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(())
    }
}

struct Entry {
    record: Arc<Record>,
    refs: u32,
}

fn objects() -> MutexGuard<'static, HashMap<usize, Entry>> {
    static LIVE: OnceLock<Mutex<HashMap<usize, Entry>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn record(this: This) -> PrtResult<Arc<Record>> {
    objects()
        .get(&(this as usize))
        .map(|e| e.record.clone())
        .ok_or(D3DERR_INVALIDCALL)
}

fn retain(this: This) -> PrtResult<u32> {
    let mut live = objects();
    let entry = live.get_mut(&(this as usize)).ok_or(D3DERR_INVALIDCALL)?;
    entry.refs = entry.refs.checked_add(1).ok_or(E_OUTOFMEMORY)?;
    Ok(entry.refs)
}

unsafe extern "win64" fn add_ref(this: This) -> u32 {
    retain(this).unwrap_or(0)
}

unsafe extern "win64" fn release(this: This) -> u32 {
    let mut live = objects();
    let Some(entry) = live.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.refs -= 1;
    if entry.refs != 0 {
        return entry.refs;
    }
    // Dropping the last record can invoke a foreign gutter helper.
    let old = live.remove(&(this as usize));
    drop(live);
    drop(old);
    0
}

unsafe fn create(shape: Shape, out: *mut *mut c_void) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        write_null_out(out);
        let mut data = Vec::new();
        shape.resize(&mut data)?;
        allocate(shape, data, out)
    })
}

unsafe fn allocate(shape: Shape, data: Vec<f32>, out: *mut This) -> PrtResult {
    checked_range(out, 1, true)?;
    if shape.checked_count()? != data.len() {
        return Err(D3DERR_INVALIDCALL);
    }
    let buffer = Buffer {
        shape,
        data,
        access: Access::Idle,
        gutter: None,
    };
    let record = Arc::new(Record {
        header: Box::new(vtable() as usize),
        data: Mutex::new(buffer),
    });
    let key = record.address();
    let mut live = objects();
    live.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    live.insert(key, Entry { record, refs: 1 });
    out.write_unaligned(key as This);
    Ok(())
}

pub(super) unsafe fn create_buffer(
    samples: u32,
    coeffs: u32,
    channels: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    create(
        Shape {
            samples,
            coeffs,
            channels,
            width: 0,
            height: 0,
        },
        out,
    )
}

pub(super) unsafe fn create_buffer_tex(
    width: u32,
    height: u32,
    coeffs: u32,
    channels: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    // Zero or unrepresentable texel counts fail before allocation.
    let samples = width.checked_mul(height).unwrap_or(0);
    create(
        Shape {
            samples,
            coeffs,
            channels,
            width,
            height,
        },
        out,
    )
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    run(|| {
        let object = record(this).map_err(|_| E_INVALIDARG)?;
        object
            .validate_range(&object.lock(), out.cast(), size_of::<This>(), true)
            .map_err(|_| E_POINTER)?;
        let id = checked_range(iid, 1, false)
            .ok()
            .map(|_| iid.read_unaligned());
        write_null_out(out);
        let id = id.ok_or(E_POINTER)?;
        if ![IID_IUnknown, IID_PRT_BUFFER].contains(&id) {
            crate::com::warn_qi_failed_once("ID3DXPRTBuffer", &id);
            return Err(E_NOINTERFACE);
        }
        retain(this)?;
        out.write_unaligned(this);
        Ok(())
    })
}

unsafe extern "win64" fn samples(this: This) -> u32 {
    record(this).map_or(0, |r| r.lock().shape.samples)
}

unsafe extern "win64" fn coeffs(this: This) -> u32 {
    record(this).map_or(0, |r| r.lock().shape.coeffs)
}

unsafe extern "win64" fn channels(this: This) -> u32 {
    record(this).map_or(0, |r| r.lock().shape.channels)
}

unsafe extern "win64" fn is_texture(this: This) -> BOOL {
    record(this).map_or(0, |r| r.lock().shape.is_texture() as BOOL)
}

unsafe extern "win64" fn width(this: This) -> u32 {
    record(this).map_or(0, |r| r.lock().shape.width)
}

unsafe extern "win64" fn height(this: This) -> u32 {
    record(this).map_or(0, |r| r.lock().shape.height)
}

unsafe extern "win64" fn resize(this: This, new_size: u32) -> HRESULT {
    run(|| {
        let object = record(this)?;
        let mut s = object.lock();
        // A texture's sample count must remain width * height.
        if s.access != Access::Idle || (s.shape.is_texture() && new_size != s.shape.samples) {
            return Err(D3DERR_INVALIDCALL);
        }
        let next = Shape {
            samples: new_size,
            ..s.shape
        };
        next.resize(&mut s.data)?;
        s.shape = next;
        Ok(())
    })
}

unsafe extern "win64" fn lock_buffer(
    this: This,
    start: u32,
    count: u32,
    out: *mut *mut f32,
) -> HRESULT {
    run(|| {
        let object = record(this)?;
        let mut s = object.lock();
        object.validate_range(&s, out.cast(), size_of::<*mut f32>(), true)?;
        write_null_out(out);
        if s.access != Access::Idle
            || count == 0
            || start >= s.shape.samples
            || count > s.shape.samples - start
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let offset = start as usize * s.shape.stride();
        s.access = Access::Locked;
        out.write_unaligned(s.data.as_mut_ptr().add(offset));
        Ok(())
    })
}

unsafe extern "win64" fn unlock_buffer(this: This) -> HRESULT {
    run(|| {
        let object = record(this)?;
        let mut s = object.lock();
        if s.access != Access::Locked {
            return Err(D3DERR_INVALIDCALL);
        }
        s.access = Access::Idle;
        Ok(())
    })
}

unsafe extern "win64" fn scale_buffer(this: This, factor: f32) -> HRESULT {
    if !factor.is_finite() {
        crate::report_boundary_nan("ID3DXPRTBuffer::ScaleBuffer", 0, 0, "non-finite scale");
    }
    run(|| {
        let object = record(this)?;
        let mut s = object.lock();
        if s.access != Access::Idle {
            return Err(D3DERR_INVALIDCALL);
        }
        for value in &mut s.data {
            *value *= factor;
        }
        Ok(())
    })
}
crate::win64_bridge!(fn scale_buffer(This, f32) -> HRESULT);

// Reserve the storage and keep the object alive while calling another COM
// interface. A nested UnlockBuffer must never release this reservation.
struct Reservation {
    this: This,
    object: Arc<Record>,
    shape: Shape,
    data: *mut f32,
}

impl Reservation {
    unsafe fn acquire(this: This) -> PrtResult<Self> {
        let object = record(this)?;
        let mut s = object.lock();
        if s.access != Access::Idle {
            return Err(D3DERR_INVALIDCALL);
        }
        retain(this)?;
        s.access = Access::Callback;
        let shape = s.shape;
        let data = s.data.as_mut_ptr();
        drop(s);
        Ok(Self {
            this,
            object,
            shape,
            data,
        })
    }

    fn validate_range(&self, ptr: *const u8, bytes: usize, write: bool) -> PrtResult {
        self.object
            .validate_range(&self.object.lock(), ptr, bytes, write)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.object.lock().access = Access::Idle;
        unsafe {
            release(self.this);
        }
    }
}

// The input buffer, gutter helper, mesh or texture may be implemented by
// guest code. Validate the slots that will be called before locking memory.
#[derive(Clone, Copy)]
pub(super) struct Interface(pub(super) *mut c_void);

impl Interface {
    unsafe fn invoke(self, addr: usize, args: [u64; 4]) -> u32 {
        crate::call_guest8(
            addr,
            self.0 as u64,
            args[0],
            args[1],
            args[2],
            args[3],
            0,
            0,
            0,
        ) as u32
    }

    pub(super) unsafe fn get(self, slot: usize) -> PrtResult<u32> {
        Ok(self.invoke(checked_method(self.0, slot)?, [0; 4]))
    }

    unsafe fn request(self, slot: usize, args: [u64; 4]) -> PrtResult {
        let hr = self.invoke(checked_method(self.0, slot)?, args) as HRESULT;
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    // Buffer, vertex and level-zero texture locks all put Unlock in the
    // following slot. Pair it even when the returned data is unusable.
    pub(super) unsafe fn with_lock<T>(
        self,
        slot: usize,
        mut output: T,
        args: impl FnOnce(*mut T) -> [u64; 4],
        use_data: impl FnOnce(T) -> PrtResult,
    ) -> PrtResult {
        let unlock = checked_method(self.0, slot + 1)?;
        self.request(slot, args(&mut output))?;
        let result = use_data(output);
        let hr = self.invoke(unlock, [0; 4]) as HRESULT;
        result?;
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }
}

unsafe extern "win64" fn add_buffer(this: This, other: *mut c_void) -> HRESULT {
    if !this.is_null() && this.cast() == other {
        return scale_buffer(this, 2.);
    }
    run(|| {
        let dst = Reservation::acquire(this)?;
        let shape = dst.shape;
        // The SDK also requires matching storage classes and dimensions.
        let src = Interface(other);
        if src.get(3)? != shape.samples
            || src.get(4)? != shape.coeffs
            || src.get(5)? != shape.channels
            || (src.get(6)? != 0) != shape.is_texture()
            || (shape.is_texture() && (src.get(7)? != shape.width || src.get(8)? != shape.height))
        {
            return Err(D3DERR_INVALIDCALL);
        }
        src.with_lock(
            10,
            null_mut::<f32>(),
            |p| [0, shape.samples as u64, p as u64, 0],
            |data| {
                let count = shape.samples as usize * shape.stride();
                dst.validate_range(data.cast(), count * size_of::<f32>(), false)?;
                for i in 0..count {
                    let value = dst.data.add(i);
                    value.write_unaligned(value.read_unaligned() + data.add(i).read_unaligned());
                }
                Ok(())
            },
        )
    })
}

unsafe extern "win64" fn attach_gh(this: This, helper: *mut c_void) -> HRESULT {
    run(|| {
        let buffer = Reservation::acquire(this)?;
        let gh = Interface(helper);
        let known_prt = objects().contains_key(&(helper as usize));
        if !buffer.shape.is_texture()
            || known_prt
            || gh.get(3)? != buffer.shape.width
            || gh.get(4)? != buffer.shape.height
        {
            return Err(D3DERR_INVALIDCALL);
        }
        checked_method(helper, 5)?;
        let retained = GutterHelper::retain(helper)?;
        let old = buffer.object.lock().gutter.replace(Arc::new(retained));
        drop(old);
        Ok(())
    })
}

unsafe extern "win64" fn release_gh(this: This) -> HRESULT {
    run(|| {
        let object = record(this)?;
        let old = object.lock().gutter.take().ok_or(D3DERR_INVALIDCALL)?;
        drop(old);
        Ok(())
    })
}

unsafe extern "win64" fn eval_gh(this: This) -> HRESULT {
    run(|| {
        let buffer = Reservation::acquire(this)?;
        let helper = buffer
            .object
            .lock()
            .gutter
            .clone()
            .ok_or(D3DERR_INVALIDCALL)?;
        // ID3DXTextureGutterHelper::ApplyGuttersFloat takes the total
        // scalars per texel, width and height as UINT values (d3dx9mesh.h).
        helper.request(
            5,
            [
                buffer.data as u64,
                buffer.shape.stride() as u64,
                buffer.shape.width as u64,
                buffer.shape.height as u64,
            ],
        )
    })
}

// One contiguous run of float components in a vertex or texel. Only the
// requested components are written, so other attributes and row padding
// retain the caller's data.
#[derive(Clone, Copy, Default)]
struct Field {
    offset: usize,
    count: usize,
    half: bool,
}

impl Field {
    unsafe fn write(self, base: *mut u8, source: *const f32) {
        let dst = base.add(self.offset);
        for i in 0..self.count {
            let value = source.add(i).read_unaligned();
            if self.half {
                dst.cast::<u16>()
                    .add(i)
                    .write_unaligned(math::float_32_to_16(value));
            } else {
                dst.cast::<f32>().add(i).write_unaligned(value);
            }
        }
    }
}

unsafe extern "win64" fn extract_texture(
    this: This,
    channel: u32,
    start: u32,
    count: u32,
    texture: *mut c_void,
) -> HRESULT {
    run(|| {
        let src = Reservation::acquire(this)?;
        let shape = src.shape;
        if !shape.is_texture()
            || channel >= shape.channels
            || count == 0
            || start >= shape.coeffs
            || count > shape.coeffs - start
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let texture = Interface(texture);
        // IDirect3DTexture9::GetLevelDesc(0), LockRect(0), UnlockRect(0).
        let mut desc = D3DSURFACE_DESC::default();
        texture.request(17, [0, std::ptr::addr_of_mut!(desc) as u64, 0, 0])?;
        if (desc.width, desc.height) != (shape.width, shape.height) || desc.multi_sample_type != 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        // Preserve signed, unbounded PRT values. A normalized or packed
        // color would clamp or quantize these coefficients without a
        // caller-supplied scale. Reject it before acquiring the texture.
        let Some(format) = Format::color_layout(desc.format).filter(|f| f.rgb == Channel::Float)
        else {
            log::warn!("ID3DXPRTBuffer::ExtractTexture cannot store {count} coefficients in non-floating D3DFORMAT {:#x}",desc.format);
            return Err(D3DERR_INVALIDCALL);
        };
        let half = format.bits[1] == 16;
        let pixel_bytes = format.bytes;
        let lanes = pixel_bytes / if half { 2 } else { 4 };
        if count as usize > lanes {
            return Err(D3DERR_INVALIDCALL);
        }
        let field = Field {
            offset: 0,
            count: count as usize,
            half,
        };
        let offset = (channel * shape.coeffs + start) as usize;
        texture.with_lock(
            19,
            D3DLOCKED_RECT {
                pitch: 0,
                bits: null_mut(),
            },
            |p| [0, p as u64, 0, 0],
            |rect| {
                let pitch = usize::try_from(rect.pitch).map_err(|_| D3DERR_INVALIDCALL)?;
                let row_bytes = pixel_bytes * shape.width as usize;
                if pitch < row_bytes {
                    return Err(D3DERR_INVALIDCALL);
                }
                let bytes = pitch
                    .checked_mul(shape.height as usize - 1)
                    .and_then(|v| v.checked_add(row_bytes))
                    .filter(|&span| span <= MAX_LOCKED_BYTES)
                    .ok_or(D3DERR_INVALIDCALL)?;
                src.validate_range(rect.bits.cast(), bytes, true)?;
                for y in 0..shape.height as usize {
                    let row = rect.bits.cast::<u8>().add(y * pitch);
                    for x in 0..shape.width as usize {
                        let index = y * shape.width as usize + x;
                        field.write(
                            row.add(x * pixel_bytes),
                            src.data.add(index * shape.stride() + offset),
                        );
                    }
                }
                Ok(())
            },
        )
    })
}

unsafe extern "win64" fn extract_to_mesh(
    this: This,
    count: u32,
    usage: u32,
    first_index: u32,
    scene: *mut c_void,
) -> HRESULT {
    run(|| {
        let src = Reservation::acquire(this)?;
        let shape = src.shape;
        // MAXD3DDECLUSAGE is SAMPLE (13), MAXD3DDECLUSAGEINDEX is 15.
        if shape.is_texture()
            || shape.channels != 1
            || count == 0
            || count > shape.coeffs
            || usage > 13
            || first_index > 15
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let mesh = Interface(scene);
        // ID3DXBaseMesh::GetNumVertices, GetDeclaration, GetNumBytesPerVertex.
        if mesh.get(5)? != shape.samples {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut decl = [Element::default(); mesh::MAX_DECLARATION];
        mesh.request(7, [decl.as_mut_ptr() as u64, 0, 0, 0])?;
        let stride = mesh.get(8)?;
        // A guest can report a larger stride than the device's vertex
        // buffer allocation permits. Reject it before calling LockVertexBuffer.
        let bytes = (shape.samples as usize)
            .checked_mul(stride as usize)
            .filter(|&n| n <= MAX_BUFFER)
            .ok_or(D3DERR_INVALIDCALL)?;
        let end = decl
            .iter()
            .position(|e| e.stream == 0xff)
            .ok_or(D3DERR_INVALIDCALL)?;
        let mut last_end = 0;
        for e in &decl[..end] {
            let size = mesh::TYPE_SIZE
                .get(e.elem_type as usize)
                .ok_or(D3DERR_INVALIDCALL)?;
            if e.stream != 0 || (e.offset as u32) < last_end {
                return Err(D3DERR_INVALIDCALL);
            }
            last_end = e.offset as u32 + *size as u32;
            if last_end > stride {
                return Err(D3DERR_INVALIDCALL);
            }
        }

        // Resolve consecutive usage indices before taking the mesh lock.
        let mut fields = [Field::default(); 16];
        let mut remaining = count as usize;
        let mut used = 0;
        for index in first_index..=15 {
            let mut matching = decl[..end]
                .iter()
                .filter(|e| e.usage as u32 == usage && e.usage_index as u32 == index);
            let e = matching.next().ok_or(D3DERR_INVALIDCALL)?;
            if matching.next().is_some() || e.method != 0 {
                return Err(D3DERR_INVALIDCALL);
            }
            let half = match e.elem_type {
                0..=3 => false,  // FLOAT1 through FLOAT4
                15 | 16 => true, // FLOAT16_2 and FLOAT16_4
                kind => {
                    log::warn!("ID3DXPRTBuffer::ExtractToMesh requires a floating declaration at usage {usage} index {index}, got D3DDECLTYPE {kind}");
                    return Err(D3DERR_INVALIDCALL);
                }
            };
            let lanes = mesh::TYPE_SIZE[e.elem_type as usize] as usize / if half { 2 } else { 4 };
            let n = remaining.min(lanes);
            fields[used] = Field {
                offset: e.offset as usize,
                count: n,
                half,
            };
            used += 1;
            remaining -= n;
            if remaining == 0 {
                break;
            }
        }
        if remaining != 0 {
            return Err(D3DERR_INVALIDCALL);
        }

        // ID3DXBaseMesh::LockVertexBuffer and UnlockVertexBuffer.
        mesh.with_lock(
            15,
            null_mut::<u8>(),
            |p| [0, p as u64, 0, 0],
            |vertices| {
                src.validate_range(vertices, bytes, true)?;
                for i in 0..shape.samples as usize {
                    let vertex = vertices.add(i * stride as usize);
                    let mut input = src.data.add(i * shape.stride());
                    for field in &fields[..used] {
                        field.write(vertex, input);
                        input = input.add(field.count);
                    }
                }
                Ok(())
            },
        )
    })
}

fn vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        name_iid(IID_PRT_BUFFER, "ID3DXPRTBuffer");
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            samples as *const () as usize,
            coeffs as *const () as usize,
            channels as *const () as usize,
            is_texture as *const () as usize,
            width as *const () as usize,
            height as *const () as usize,
            resize as *const () as usize,
            lock_buffer as *const () as usize,
            unlock_buffer as *const () as usize,
            crate::bridge_entry!(scale_buffer) as usize,
            add_buffer as *const () as usize,
            attach_gh as *const () as usize,
            release_gh as *const () as usize,
            eval_gh as *const () as usize,
            extract_texture as *const () as usize,
            extract_to_mesh as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::super::image;
    use super::*;
    use crate::com::{
        com_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
        register_vtable, ComObj,
    };
    use crate::types::E_FAIL;
    use std::cell::Cell;

    unsafe fn vertex(n: u32, k: u32, c: u32) -> This {
        let mut p = null_mut();
        assert_eq!(create_buffer(n, k, c, &mut p), S_OK);
        p.cast()
    }

    unsafe fn texture() -> This {
        let mut p = null_mut();
        assert_eq!(create_buffer_tex(2, 2, 4, 3, &mut p), S_OK);
        p.cast()
    }

    unsafe fn lock_all(b: This) -> *mut f32 {
        let mut ptr = null_mut();
        assert_eq!(lock_buffer(b, 0, samples(b), &mut ptr), S_OK);
        assert!(!ptr.is_null());
        ptr
    }

    unsafe fn fill(b: This) {
        let ptr = lock_all(b);
        for i in 0..(samples(b) * coeffs(b) * channels(b)) as usize {
            ptr.add(i).write_unaligned((i + 1) as f32);
        }
        assert_eq!(unlock_buffer(b), S_OK);
    }

    #[test]
    fn factories_query_dimensions_and_reject_invalid_sizes() {
        type Vertex = unsafe extern "win64" fn(u32, u32, u32, *mut *mut c_void) -> HRESULT;
        type Texture = unsafe extern "win64" fn(u32, u32, u32, u32, *mut *mut c_void) -> HRESULT;
        unsafe {
            let make: Vertex =
                std::mem::transmute(crate::lookup("d3dx9_43.dll", "D3DXCreatePRTBuffer").unwrap());
            let make_tex: Texture = std::mem::transmute(
                crate::lookup("d3dx9_24.dll", "D3DXCreatePRTBufferTex").unwrap(),
            );
            let mut storage = [usize::MAX; 2];
            let out = storage.as_mut_ptr().byte_add(1).cast::<*mut c_void>();
            assert_eq!(make(0, 9, 3, out), D3DERR_INVALIDCALL);
            assert!(out.read_unaligned().is_null());
            assert_eq!(make(4, 0, 1, out), D3DERR_INVALIDCALL);
            assert_eq!(make(4, 3, 2, out), D3DERR_INVALIDCALL);
            assert_eq!(make(1, 1, 1, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(make(u32::MAX, 36, 3, out), E_OUTOFMEMORY);
            let too_many = (MAX_BUFFER / size_of::<f32>()) as u32 + 1;
            assert_eq!(make(too_many, 1, 1, out), E_OUTOFMEMORY);
            assert_eq!(make_tex(4096, 4096, 2, 3, out), E_OUTOFMEMORY);
            assert!(out.read_unaligned().is_null());
            assert_eq!(make_tex(0, 4, 9, 1, out), D3DERR_INVALIDCALL);
            assert_eq!(make_tex(u32::MAX, 2, 9, 1, out), D3DERR_INVALIDCALL);
            assert!(out.read_unaligned().is_null());

            assert_eq!(make_tex(3, 2, 9, 3, out), S_OK);
            let obj = out.read_unaligned();
            for (slot, expected) in (3..=8).zip([6, 9, 3, 1, 3, 2]) {
                assert_eq!(com_call_slot_raw(obj, slot, &[]).unwrap() as u32, expected);
            }
            let mut id = [0_u32; 5];
            let iid = id.as_mut_ptr().byte_add(1).cast::<Guid>();
            for supported in [IID_IUnknown, IID_PRT_BUFFER] {
                iid.write_unaligned(supported);
                assert_eq!(com_call_qi(obj, iid, out), S_OK);
                assert_eq!(out.read_unaligned(), obj);
                assert_eq!(com_call_release(obj), 1);
            }
            assert_eq!(com_call_qi(obj, &Guid::ZERO, out), E_NOINTERFACE);
            assert!(out.read_unaligned().is_null());
            assert_eq!(resize(obj.cast(), 5), D3DERR_INVALIDCALL);
            assert_eq!(com_call_release(obj), 0);
        }
    }

    #[test]
    fn stale_interfaces_and_aliasing_outputs_cannot_reach_owned_storage() {
        unsafe {
            let b = vertex(2, 3, 1);
            let mut forged = vtable() as usize;
            let fake = std::ptr::addr_of_mut!(forged).cast();
            let mut out = null_mut();
            assert_eq!(query(fake, &IID_PRT_BUFFER, &mut out), E_INVALIDARG);
            assert_eq!(samples(fake), 0);
            assert_eq!(add_ref(fake), 0);
            assert_eq!(release(fake), 0);
            assert_eq!(resize(fake, 4), D3DERR_INVALIDCALL);
            assert_eq!(query(b, &IID_IUnknown, b.cast()), E_POINTER);
            assert_eq!(
                query(b, std::ptr::without_provenance(usize::MAX), &mut out),
                E_POINTER
            );
            assert_eq!(
                lock_buffer(b, 0, 1, b.byte_add(1).cast()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                lock_buffer(b, 0, 1, vtable().cast_mut().cast()),
                D3DERR_INVALIDCALL
            );
            let ptr = lock_all(b);
            ptr.write_unaligned(42.);
            assert_eq!(unlock_buffer(b), S_OK);
            assert_eq!(query(b, &IID_PRT_BUFFER, ptr.cast()), E_POINTER);
            assert_eq!(
                lock_buffer(b, 0, 1, ptr.byte_add(1).cast()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(lock_all(b).read_unaligned(), 42.);
            assert_eq!(unlock_buffer(b), S_OK);
            // A nominally matching 1x1 PRT has samples and coeffs in the
            // two dimension slots, but is not a gutter interface.
            let mut single = null_mut();
            assert_eq!(create_buffer_tex(1, 1, 1, 1, &mut single), S_OK);
            assert_eq!(attach_gh(single, single), D3DERR_INVALIDCALL);
            assert_eq!(release(single), 0);
            objects().get_mut(&(b as usize)).unwrap().refs = u32::MAX;
            assert_eq!(query(b, &IID_PRT_BUFFER, &mut out), E_OUTOFMEMORY);
            assert!(out.is_null());
            assert_eq!(add_ref(b), 0);
            assert_eq!(objects()[&(b as usize)].refs, u32::MAX);
            objects().get_mut(&(b as usize)).unwrap().refs = 1;
            assert_eq!(add_ref(b), 2);
            assert_eq!(release(b), 1);
            assert_eq!(release(b), 0);
            assert_eq!(samples(b), 0);
            assert_eq!(resize(b, 1), D3DERR_INVALIDCALL);
            assert_eq!(add_ref(b), 0);
            assert_eq!(release(b), 0);
        }
    }

    #[test]
    fn locks_are_sample_based_and_resize_preserves_data_on_failure() {
        unsafe {
            let a = vertex(2, 3, 3);
            let b = vertex(2, 3, 3);
            let incompatible = vertex(2, 9, 1);
            let mut slot = [0_usize; 2];
            let out = slot.as_mut_ptr().byte_add(3).cast::<*mut f32>();
            assert_eq!(lock_buffer(a, 1, u32::MAX, out), D3DERR_INVALIDCALL);
            assert_eq!(lock_buffer(a, 2, 1, out), D3DERR_INVALIDCALL);
            assert_eq!(lock_buffer(a, 0, 1, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(lock_buffer(a, 1, 1, out), S_OK);
            let tail = out.read_unaligned();
            assert_eq!(tail.cast::<[f32; 9]>().read_unaligned(), [0.; 9]);
            tail.write_unaligned(1.5);
            assert_eq!(lock_buffer(a, 0, 1, out), D3DERR_INVALIDCALL);
            assert!(out.read_unaligned().is_null());
            assert_eq!(scale_buffer(a, 2.), D3DERR_INVALIDCALL);
            assert_eq!(resize(a, 3), D3DERR_INVALIDCALL);
            assert_eq!(add_buffer(b, a.cast()), D3DERR_INVALIDCALL);
            assert_eq!(unlock_buffer(a), S_OK);
            assert_eq!(unlock_buffer(a), D3DERR_INVALIDCALL);

            // A distinct XMM0 and integer slot catch an unbridged ScaleBuffer.
            let addr = checked_method(a.cast(), 12).unwrap();
            let xmm = [7_f32.to_bits() as u128, (-2_f32).to_bits() as u128, 0, 0];
            let (hr, _) = crate::call_guest8_xmm(addr, a as u64, 1, 0, 0, 0, 0, 0, 0, xmm);
            assert_eq!(hr as HRESULT, S_OK);
            fill(b);
            assert_eq!(add_buffer(a, b.cast()), S_OK);
            assert_eq!(add_buffer(a, a.cast()), S_OK);
            assert_eq!(add_buffer(a, incompatible.cast()), D3DERR_INVALIDCALL);
            assert_eq!(resize(a, u32::MAX), E_OUTOFMEMORY);
            assert_eq!(
                resize(a, (MAX_BUFFER / (9 * size_of::<f32>())) as u32 + 1),
                E_OUTOFMEMORY
            );
            assert_eq!(samples(a), 2);
            assert_eq!(resize(a, 3), S_OK);
            let data = lock_all(a);
            assert_eq!(data.read_unaligned(), 2.);
            assert_eq!(data.add(9).read_unaligned(), 14.);
            assert_eq!(data.add(17).read_unaligned(), 36.);
            assert_eq!(data.add(18).cast::<[f32; 9]>().read_unaligned(), [0.; 9]);
            assert_eq!(unlock_buffer(a), S_OK);
            assert_eq!(resize(a, 1), S_OK);
            assert_eq!(resize(a, 2), S_OK);
            assert_eq!(lock_all(a).add(9).read_unaligned(), 0.);
            assert_eq!(unlock_buffer(a), S_OK);
            for obj in [a, b, incompatible] {
                assert_eq!(com_call_release(obj.cast()), 0);
            }
        }
    }

    #[test]
    fn foreign_add_checks_for_aliases_and_reserves_storage_until_unlock() {
        struct Source {
            target: This,
            data: Cell<*mut f32>,
            unlocks: Cell<u32>,
        }
        type Foreign = *mut ComObj<Source>;
        unsafe extern "win64" fn length(_: Foreign) -> u32 {
            2
        }
        unsafe extern "win64" fn single(_: Foreign) -> u32 {
            1
        }
        unsafe extern "win64" fn per_vertex(_: Foreign) -> BOOL {
            0
        }
        unsafe extern "win64" fn lock(
            src: Foreign,
            start: u32,
            count: u32,
            out: *mut *mut f32,
        ) -> HRESULT {
            let src = ComObj::inner(src);
            if (start, count) != (0, 2)
                || resize(src.target, 3) != D3DERR_INVALIDCALL
                || unlock_buffer(src.target) != D3DERR_INVALIDCALL
            {
                return E_FAIL;
            }
            out.write_unaligned(src.data.get());
            S_OK
        }
        unsafe extern "win64" fn unlock(src: Foreign) -> HRESULT {
            let src = ComObj::inner(src);
            src.unlocks.set(src.unlocks.get() + 1);
            if scale_buffer(src.target, -1.) == D3DERR_INVALIDCALL {
                S_OK
            } else {
                E_FAIL
            }
        }
        unsafe {
            let mut table = [0; 12];
            table[3] = length as *const () as usize;
            table[4] = length as *const () as usize;
            table[5] = single as *const () as usize;
            table[6] = per_vertex as *const () as usize;
            table[10] = lock as *const () as usize;
            table[11] = unlock as *const () as usize;
            let table = register_vtable(table);
            let target = vertex(2, 2, 1);
            fill(target);
            let alias = lock_all(target);
            assert_eq!(unlock_buffer(target), S_OK);
            let source = ComObj::new(
                table.as_ptr(),
                Source {
                    target,
                    data: Cell::new(null_mut()),
                    unlocks: Cell::new(0),
                },
            );
            let state = ComObj::inner(source);
            for bad in [null_mut(), alias, alias.add(1)] {
                state.data.set(bad);
                assert_eq!(add_buffer(target, source.cast()), D3DERR_INVALIDCALL);
            }
            assert_eq!(state.unlocks.get(), 3);
            assert_eq!(
                lock_all(target).cast::<[f32; 4]>().read_unaligned(),
                [1., 2., 3., 4.]
            );
            assert_eq!(unlock_buffer(target), S_OK);
            let mut bytes = [0_u32; 5];
            let input = bytes.as_mut_ptr().byte_add(1).cast::<f32>();
            input.cast::<[f32; 4]>().write_unaligned([-2., 3., 5., -9.]);
            state.data.set(input);
            assert_eq!(add_buffer(target, source.cast()), S_OK);
            assert_eq!(state.unlocks.get(), 4);
            assert_eq!(
                lock_all(target).cast::<[f32; 4]>().read_unaligned(),
                [-1., 5., 8., -5.]
            );
            assert_eq!(unlock_buffer(target), S_OK);
            assert_eq!(ComObj::release(source), 0);
            assert_eq!(release(target), 0);
        }
    }

    struct Gutter {
        owner: This,
        result: HRESULT,
    }
    type Gh = *mut ComObj<Gutter>;

    unsafe extern "win64" fn two(_: Gh) -> u32 {
        2
    }

    unsafe extern "win64" fn apply(
        this: Gh,
        data: *mut f32,
        stride: u32,
        width: u32,
        height: u32,
    ) -> HRESULT {
        let owner = ComObj::inner(this).owner;
        if (stride, width, height) != (12, 2, 2)
            || unlock_buffer(owner) != D3DERR_INVALIDCALL
            || scale_buffer(owner, 1.) != D3DERR_INVALIDCALL
            || release_gh(owner) != S_OK
            || ComObj::ref_count(this) != 2
        {
            return E_FAIL;
        }
        data.add(47).write_unaligned(23.);
        ComObj::inner(this).result
    }

    #[test]
    fn final_external_release_during_gutter_callback_keeps_storage_live_until_return() {
        unsafe extern "win64" fn relinquish(
            this: Gh,
            data: *mut f32,
            stride: u32,
            width: u32,
            height: u32,
        ) -> HRESULT {
            let owner = ComObj::inner(this).owner;
            if (stride, width, height) != (12, 2, 2)
                || release(owner) != 1
                || samples(owner) != 4
                || unlock_buffer(owner) != D3DERR_INVALIDCALL
            {
                return E_FAIL;
            }
            data.add(47).write_unaligned(11.);
            S_OK
        }
        unsafe {
            let table = register_vtable([
                0,
                com_add_ref::<Gutter> as *const () as usize,
                com_release::<Gutter> as *const () as usize,
                two as *const () as usize,
                two as *const () as usize,
                relinquish as *const () as usize,
            ]);
            let owner = texture();
            let helper = ComObj::new(
                table.as_ptr(),
                Gutter {
                    owner,
                    result: S_OK,
                },
            );
            assert_eq!(attach_gh(owner, helper.cast()), S_OK);
            assert_eq!(ComObj::ref_count(helper), 2);
            assert_eq!(eval_gh(owner), S_OK);
            assert_eq!(samples(owner), 0);
            assert_eq!(ComObj::ref_count(helper), 1);
            assert_eq!(ComObj::release(helper), 0);
        }
    }

    #[test]
    fn gutter_callbacks_can_detach_without_losing_ownership_or_deadlocking() {
        unsafe {
            let table = register_vtable([
                0,
                com_add_ref::<Gutter> as *const () as usize,
                com_release::<Gutter> as *const () as usize,
                two as *const () as usize,
                two as *const () as usize,
                apply as *const () as usize,
            ]);
            let owner = texture();
            let old = ComObj::new(
                table.as_ptr(),
                Gutter {
                    owner,
                    result: E_OUTOFMEMORY,
                },
            );
            let new = ComObj::new(
                table.as_ptr(),
                Gutter {
                    owner,
                    result: S_OK,
                },
            );
            assert_eq!(eval_gh(owner), D3DERR_INVALIDCALL);
            assert_eq!(attach_gh(owner, old.cast()), S_OK);
            assert_eq!(ComObj::ref_count(old), 2);
            assert_eq!(attach_gh(owner, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(ComObj::ref_count(old), 2);
            assert_eq!(attach_gh(owner, new.cast()), S_OK);
            assert_eq!(ComObj::ref_count(old), 1);
            assert_eq!(eval_gh(owner), S_OK);
            assert_eq!(ComObj::ref_count(new), 1);
            assert_eq!(release_gh(owner), D3DERR_INVALIDCALL);
            assert_eq!(lock_all(owner).add(47).read_unaligned(), 23.);
            assert_eq!(unlock_buffer(owner), S_OK);
            assert_eq!(attach_gh(owner, old.cast()), S_OK);
            assert_eq!(eval_gh(owner), E_OUTOFMEMORY);
            assert_eq!(attach_gh(owner, old.cast()), S_OK);
            assert_eq!(com_call_release(owner.cast()), 0);
            assert_eq!(ComObj::release(old), 0);
            assert_eq!(ComObj::release(new), 0);
        }
    }

    struct Mapping {
        data: *mut u8,
        stride: Cell<i32>,
        format: Cell<u32>,
        declaration: Cell<u8>,
        multisample: Cell<u32>,
        lock_result: Cell<HRESULT>,
        unlocks: Cell<u32>,
        unlock_result: Cell<HRESULT>,
    }
    type Mapped = *mut ComObj<Mapping>;

    impl Mapping {
        fn new(vtable: &[usize], data: *mut u8) -> Mapped {
            ComObj::new(
                vtable.as_ptr(),
                Self {
                    data,
                    stride: Cell::new(32),
                    format: Cell::new(image::D3DFMT_A32B32G32R32F),
                    declaration: Cell::new(1),
                    multisample: Cell::new(0),
                    lock_result: Cell::new(S_OK),
                    unlocks: Cell::new(0),
                    unlock_result: Cell::new(S_OK),
                },
            )
        }
    }

    unsafe extern "win64" fn describe(
        this: Mapped,
        level: u32,
        out: *mut D3DSURFACE_DESC,
    ) -> HRESULT {
        if level != 0 {
            return E_FAIL;
        }
        out.write_unaligned(D3DSURFACE_DESC {
            width: 2,
            height: 2,
            format: ComObj::inner(this).format.get(),
            multi_sample_type: ComObj::inner(this).multisample.get(),
            ..Default::default()
        });
        S_OK
    }

    unsafe extern "win64" fn lock_rect(
        this: Mapped,
        level: u32,
        out: *mut D3DLOCKED_RECT,
        rect: *const c_void,
        flags: u32,
    ) -> HRESULT {
        if level != 0 || !rect.is_null() || flags != 0 {
            return E_FAIL;
        }
        let m = ComObj::inner(this);
        if m.lock_result.get() < 0 {
            return m.lock_result.get();
        }
        out.write_unaligned(D3DLOCKED_RECT {
            pitch: m.stride.get(),
            bits: m.data.cast(),
        });
        S_OK
    }

    unsafe extern "win64" fn unmap(this: Mapped) -> HRESULT {
        let m = ComObj::inner(this);
        m.unlocks.set(m.unlocks.get() + 1);
        m.unlock_result.get()
    }

    unsafe extern "win64" fn unlock_rect(this: Mapped, level: u32) -> HRESULT {
        if level != 0 {
            return E_FAIL;
        }
        unmap(this)
    }

    #[test]
    fn texture_maps_preserve_pitch_padding_and_pair_failed_copies_with_unlock() {
        unsafe {
            let mut table = [0; 21];
            table[17] = describe as *const () as usize;
            table[19] = lock_rect as *const () as usize;
            table[20] = unlock_rect as *const () as usize;
            let table = register_vtable(table);
            let b = texture();
            fill(b);
            let mut bytes = [0xab_u8; 80];
            let dst = Mapping::new(&table, bytes.as_mut_ptr().add(1));
            let m = ComObj::inner(dst);
            m.stride.set(35);
            let extract = |channel, start, count| {
                com_call_slot_raw(b.cast(), 17, &[channel, start, count, dst as u64]).unwrap()
                    as HRESULT
            };
            m.multisample.set(2);
            assert_eq!(extract(1, 1, 3), D3DERR_INVALIDCALL);
            m.multisample.set(0);
            for code in [image::D3DFMT_A8R8G8B8, image::D3DFMT_DXT5, 0] {
                m.format.set(code);
                assert_eq!(extract(1, 1, 3), D3DERR_INVALIDCALL);
            }
            assert_eq!(m.unlocks.get(), 0);
            assert_eq!(bytes, [0xab; 80]);
            m.format.set(image::D3DFMT_A32B32G32R32F);
            assert_eq!(extract(1, 1, 3), S_OK);
            let mut expected = [0xab; 80];
            for i in 0..4 {
                let offset = 1 + (i / 2) * 35 + (i % 2) * 16;
                for k in 0..3 {
                    let at = offset + k * 4;
                    expected[at..at + 4].copy_from_slice(&((6 + 12 * i + k) as f32).to_ne_bytes());
                }
            }
            assert_eq!(bytes, expected);
            assert_eq!(extract(3, 1, 3), D3DERR_INVALIDCALL);
            assert_eq!(extract(1, 3, u32::MAX as u64), D3DERR_INVALIDCALL);
            assert_eq!(m.unlocks.get(), 1);
            m.lock_result.set(E_FAIL);
            assert_eq!(extract(1, 1, 3), E_FAIL);
            assert_eq!(m.unlocks.get(), 1);
            m.lock_result.set(S_OK);
            m.stride.set(31);
            assert_eq!(extract(1, 1, 3), D3DERR_INVALIDCALL);
            assert_eq!(m.unlocks.get(), 2);
            assert_eq!(bytes, expected);
            m.format.set(image::D3DFMT_G16R16F);
            assert_eq!(extract(0, 0, 3), D3DERR_INVALIDCALL);
            assert_eq!(extract(0, 0, 2), S_OK);
            assert_eq!(&bytes[1..5], &[0, 0x3c, 0, 0x40]);
            m.unlock_result.set(E_FAIL);
            assert_eq!(extract(0, 0, 2), E_FAIL);
            assert_eq!(m.unlocks.get(), 4);
            m.unlock_result.set(S_OK);
            m.stride.set(MAX_LOCKED_BYTES as i32);
            assert_eq!(extract(0, 0, 2), D3DERR_INVALIDCALL);
            assert_eq!(m.unlocks.get(), 5);
            m.stride.set(31);
            for (format, lanes, half) in [
                (image::D3DFMT_R16F, 1, true),
                (image::D3DFMT_A16B16G16R16F, 4, true),
                (image::D3DFMT_R32F, 1, false),
                (image::D3DFMT_G32R32F, 2, false),
            ] {
                m.format.set(format);
                assert_eq!(extract(0, 0, lanes), S_OK);
                let pixel = m.data.add(lanes as usize * if half { 2 } else { 4 });
                if half {
                    assert_eq!(pixel.cast::<u16>().read_unaligned(), 0x4a80); // 13.0
                } else {
                    assert_eq!(pixel.cast::<f32>().read_unaligned(), 13.);
                }
            }
            assert_eq!(ComObj::release(dst), 0);
            assert_eq!(release(b), 0);
        }
    }

    unsafe extern "win64" fn vertices(_: Mapped) -> u32 {
        2
    }

    unsafe extern "win64" fn vertex_size(this: Mapped) -> u32 {
        ComObj::inner(this).stride.get() as u32
    }

    unsafe extern "win64" fn declare(this: Mapped, out: *mut Element) -> HRESULT {
        out.cast::<[Element; 4]>().write_unaligned([
            Element {
                elem_type: 2,
                ..Default::default()
            },
            Element {
                offset: 12,
                elem_type: ComObj::inner(this).declaration.get(),
                usage: 5,
                usage_index: 2,
                ..Default::default()
            },
            Element {
                offset: 24,
                elem_type: 16,
                usage: 5,
                usage_index: 3,
                ..Default::default()
            },
            mesh::END,
        ]);
        S_OK
    }

    unsafe extern "win64" fn lock_vertices(this: Mapped, flags: u32, out: *mut *mut u8) -> HRESULT {
        if flags != 0 {
            return E_FAIL;
        }
        out.write_unaligned(ComObj::inner(this).data);
        S_OK
    }

    #[test]
    fn mesh_maps_resolve_semantic_indices_before_writing() {
        unsafe {
            let mut table = [0; 17];
            table[5] = vertices as *const () as usize;
            table[7] = declare as *const () as usize;
            table[8] = vertex_size as *const () as usize;
            table[15] = lock_vertices as *const () as usize;
            table[16] = unmap as *const () as usize;
            let table = register_vtable(table);
            let b = vertex(2, 6, 1);
            fill(b);
            let mut bytes = [0xab_u8; 66];
            let dst = Mapping::new(&table, bytes.as_mut_ptr().add(1));
            let m = ComObj::inner(dst);
            let extract = |index| {
                com_call_slot_raw(b.cast(), 18, &[5, 5, index, dst as u64]).unwrap() as HRESULT
            };
            assert_eq!(extract(3), D3DERR_INVALIDCALL);
            for bad_stride in [0, 31, (MAX_BUFFER / 2 + 1) as i32, -1] {
                m.stride.set(bad_stride);
                assert_eq!(extract(2), D3DERR_INVALIDCALL);
            }
            assert_eq!(m.unlocks.get(), 0);
            assert_eq!(bytes, [0xab; 66]);
            m.stride.set(32);
            for kind in [4, 8, 12, 14, 17] {
                m.declaration.set(kind);
                assert_eq!(extract(2), D3DERR_INVALIDCALL);
            }
            assert_eq!(m.unlocks.get(), 0);
            assert_eq!(bytes, [0xab; 66]);
            m.declaration.set(1);
            assert_eq!(extract(2), S_OK);
            assert_eq!(m.unlocks.get(), 1);
            for i in 0..2 {
                let data = &bytes[1 + i * 32..1 + (i + 1) * 32];
                assert_eq!(&data[..12], &[0xab; 12]);
                assert_eq!(&data[12..16], &((i * 6 + 1) as f32).to_ne_bytes());
                assert_eq!(&data[16..20], &((i * 6 + 2) as f32).to_ne_bytes());
                assert_eq!(&data[20..24], &[0xab; 4]);
                for k in 0..3 {
                    let p = data.as_ptr().add(24 + 2 * k);
                    assert_eq!(
                        math::float_16_to_32(p.cast::<u16>().read_unaligned()),
                        (i * 6 + 3 + k) as f32
                    );
                }
                assert_eq!(&data[30..], &[0xab; 2]);
            }
            assert_eq!(ComObj::release(dst), 0);
            assert_eq!(release(b), 0);
        }
    }
}
