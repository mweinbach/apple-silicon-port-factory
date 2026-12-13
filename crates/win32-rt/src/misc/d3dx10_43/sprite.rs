//! ID3DX10Sprite. Batch layout, transforms, texture lifetime and pipeline
//! bindings follow Wine 12 dlls/d3dx10_43/sprite.c, copyright 2021 Nikolay
//! Sivov for CodeWeavers (LGPL-2.1-or-later). Sprite shaders are compiled
//! through the runtime compiler. All draws go to the caller's D3D10 device.

use super::texture::writable;
use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, register_vtable_once, ComObj, ComPtr,
    Guid,
};
use crate::d3d11::types::{D3D11_INPUT_ELEMENT_DESC, D3D11_SAMPLER_DESC};
use crate::misc::d3d10::{
    D3D10CreateStateBlock, D3D10StateBlockMaskEnableAll, D3D10_STATE_BLOCK_MASK,
};
use crate::misc::d3d10core::{
    D3D10_BUFFER_DESC, D3D10_SHADER_RESOURCE_VIEW_DESC, D3D10_SUBRESOURCE_DATA,
};
use crate::misc::d3dcompiler_47::compile_preprocessed;
use crate::misc::d3dx9_43::{
    checked_method, checked_range,
    math::{matrix_multiply, D3DXMATRIX as Matrix},
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

type Object = *mut c_void;
type This = *mut ComObj<Sprite>;
type Result<T> = std::result::Result<T, HRESULT>;
const IID: Guid = guid("ba0b762d-8d28-43ec-b9dc-2f84443b0614");
const INVALID: HRESULT = 0x8876086cu32 as HRESULT;
const SORT_TEXTURE: u32 = 1;
const BACK_FIRST: u32 = 2;
const FRONT_FIRST: u32 = 4;
const SAVE: u32 = 8;
const RETAIN: u32 = 16;
const MAX_BATCH: usize = 4096;
const MAX_SPRITES: usize = 1 << 20;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Item {
    pub world: Matrix,
    pub uv: [f32; 2],
    pub span: [f32; 2],
    pub color: [f32; 4],
    pub texture: usize,
    pub index: u32,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Vertex {
    position: [f32; 4],
    texcoord: [f32; 4],
    color: [f32; 4],
}
const _: () = assert!(size_of::<Item>() == 112 && size_of::<Vertex>() == 48);

struct Draw {
    item: Item,
    _texture: Option<ComPtr>,
}
struct State {
    flags: Option<u32>,
    view: Matrix,
    projection: Matrix,
    queue: Vec<Draw>,
    capture: Option<ComPtr>,
    renderer: Option<Renderer>,
}
struct Sprite {
    device: ComPtr,
    batch: usize,
    // Borrow the state for an operation without crossing a guest callback
    // under the mutex. A re-entrant call fails instead of deadlocking.
    state: Mutex<Option<State>>,
}

unsafe fn run(this: This, op: impl FnOnce(&Sprite, &mut State) -> Result<()>) -> HRESULT {
    if this.is_null() {
        return E_FAIL;
    }
    ComObj::add_ref(this);
    let sprite = ComObj::inner(this);
    let borrowed = sprite.state.lock().unwrap().take();
    let hr = if let Some(mut state) = borrowed {
        let result = op(sprite, &mut state);
        *sprite.state.lock().unwrap() = Some(state);
        result.err().unwrap_or(S_OK)
    } else {
        E_FAIL
    };
    ComObj::release(this);
    hr
}

unsafe fn retain(p: Object) -> Result<ComPtr> {
    checked_method(p, 1)?;
    checked_method(p, 2)?;
    ComPtr::retain(p).ok_or(INVALID)
}

unsafe fn items(ptr: *const Item, count: u32, stride: u32, flags: u32) -> Result<Vec<Draw>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let stride = if stride == 0 {
        size_of::<Item>()
    } else {
        stride as usize
    };
    if stride < size_of::<Item>() {
        return Err(E_INVALIDARG);
    }
    let n = count as usize;
    if n > MAX_SPRITES {
        return Err(E_OUTOFMEMORY);
    }
    let length = (n - 1)
        .checked_mul(stride)
        .and_then(|v| v.checked_add(size_of::<Item>()))
        .ok_or(E_INVALIDARG)?;
    checked_range(ptr.cast::<u8>(), length, false)?;
    let mut output = Vec::new();
    output.try_reserve_exact(n).map_err(|_| E_OUTOFMEMORY)?;
    for index in 0..n {
        let item = ptr.byte_add(index * stride).read_unaligned();
        output.push(Draw {
            item,
            _texture: None,
        });
    }
    // Snapshot every descriptor before the first AddRef.
    if flags & RETAIN != 0 {
        for draw in &mut output {
            if draw.item.texture != 0 {
                draw._texture = Some(retain(draw.item.texture as Object)?);
            }
        }
    }
    Ok(output)
}

unsafe fn capture(device: Object, flags: u32) -> Result<Option<ComPtr>> {
    if flags & SAVE == 0 {
        return Ok(None);
    }
    // D3D10's all-state mask invokes both get and set methods. Validate
    // the complete binding surface before recording a guest-owned device.
    for slot in (3..=31).chain(39..=63) {
        checked_method(device, slot)?;
    }
    let mut mask = D3D10_STATE_BLOCK_MASK::default();
    let hr = D3D10StateBlockMaskEnableAll(&mut mask);
    if hr < 0 {
        return Err(hr);
    }
    let mut block = null_mut();
    let hr = D3D10CreateStateBlock(device, &mask, &mut block);
    if hr < 0 {
        return Err(hr);
    }
    let block = ComPtr::from_raw(block).ok_or(E_FAIL)?;
    let hr = com_call_slot(block.as_ptr(), 3, 0, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    Ok(Some(block))
}
unsafe fn restore(block: Option<ComPtr>) -> Result<()> {
    if let Some(saved) = block {
        let hr = com_call_slot(saved.as_ptr(), 4, 0, 0, 0);
        if hr < 0 {
            return Err(hr);
        }
    }
    Ok(())
}

fn transform(v: [f32; 4], m: &Matrix) -> [f32; 4] {
    std::array::from_fn(|i| (0..4).map(|k| v[k] * m.m[k][i]).sum())
}
fn depth(item: &Item, camera: &Matrix) -> f32 {
    let p = transform(item.world.m[3], camera);
    if p[3] == 0. {
        p[2]
    } else {
        p[2] / p[3]
    }
}
fn sort(draws: &mut [Draw], flags: u32, camera: &Matrix) {
    if flags & 7 == 0 {
        return;
    }
    draws.sort_by(|a, b| {
        let mut order = std::cmp::Ordering::Equal;
        if flags & (BACK_FIRST | FRONT_FIRST) != 0 {
            order = depth(&a.item, camera).total_cmp(&depth(&b.item, camera));
            if flags & BACK_FIRST != 0 {
                order = order.reverse();
            }
        }
        if flags & SORT_TEXTURE != 0 {
            order = order.then(a.item.texture.cmp(&b.item.texture));
        }
        order
    })
}
fn mesh(item: &Item) -> [Vertex; 4] {
    std::array::from_fn(|i| {
        let x = (i >> 1) as f32;
        let y = (i & 1) as f32;
        Vertex {
            position: transform([x - 0.5, y - 0.5, 0., 1.], &item.world),
            texcoord: [
                item.uv[0] + x * item.span[0],
                item.uv[1] + (1. - y) * item.span[1],
                item.index as f32,
                0.,
            ],
            color: item.color,
        }
    })
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: *mut Object) -> HRESULT {
    if !writable(out) || checked_range(iid, 1, false).is_err() {
        return E_INVALIDARG;
    }
    qi_helper(this, iid, out, &[IID])
}
unsafe extern "win64" fn begin(this: This, flags: u32) -> HRESULT {
    run(this, |sprite, state| {
        if state.flags.is_some() {
            return Err(E_FAIL);
        }
        state.capture = capture(sprite.device.as_ptr(), flags)?;
        state.flags = Some(flags);
        Ok(())
    })
}
unsafe extern "win64" fn buffered(this: This, ptr: *const Item, count: u32) -> HRESULT {
    run(this, |_, state| {
        let flags = state.flags.ok_or(E_FAIL)?;
        if count as usize > MAX_SPRITES - state.queue.len() {
            return Err(E_OUTOFMEMORY);
        }
        state
            .queue
            .try_reserve(count as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        state.queue.extend(items(ptr, count, 0, flags)?);
        Ok(())
    })
}
unsafe extern "win64" fn flush(this: This) -> HRESULT {
    run(this, |sprite, state| {
        let flags = state.flags.ok_or(E_FAIL)?;
        let mut queue = std::mem::take(&mut state.queue);
        state.draw(sprite, &mut queue, flags)
    })
}

unsafe extern "win64" fn immediate(
    this: This,
    ptr: *const Item,
    count: u32,
    stride: u32,
    flags: u32,
) -> HRESULT {
    run(this, |sprite, state| {
        let mut draws = items(ptr, count, stride, flags)?;
        if draws.is_empty() {
            return Ok(());
        }
        let captured = capture(sprite.device.as_ptr(), flags)?;
        let result = state.draw(sprite, &mut draws, flags);
        result.and(restore(captured))
    })
}
unsafe extern "win64" fn end(this: This) -> HRESULT {
    run(this, |sprite, state| {
        let flags = state.flags.take().ok_or(E_FAIL)?;
        let mut queue = std::mem::take(&mut state.queue);
        let result = state.draw(sprite, &mut queue, flags);
        result.and(restore(state.capture.take()))
    })
}

unsafe extern "win64" fn get_matrix<const PROJECTION: bool>(
    this: This,
    out: *mut Matrix,
) -> HRESULT {
    run(this, |_, state| {
        if !writable(out) {
            return Err(E_FAIL);
        }
        out.write_unaligned(if PROJECTION {
            state.projection
        } else {
            state.view
        });
        Ok(())
    })
}
unsafe extern "win64" fn set_matrix<const PROJECTION: bool>(
    this: This,
    matrix: *const Matrix,
) -> HRESULT {
    run(this, |_, state| {
        checked_range(matrix, 1, false).map_err(|_| E_FAIL)?;
        let target = if PROJECTION {
            &mut state.projection
        } else {
            &mut state.view
        };
        *target = matrix.read_unaligned();
        Ok(())
    })
}
unsafe extern "win64" fn get_device(this: This, out: *mut Object) -> HRESULT {
    run(this, |sprite, _| {
        if !writable(out) {
            return Err(E_FAIL);
        }
        let device = sprite.device.clone();
        if !writable(out) {
            return Err(E_FAIL);
        }
        out.write_unaligned(device.into_raw());
        Ok(())
    })
}

fn table() -> *const usize {
    static TABLE: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Sprite> as *const () as usize,
            com_release::<Sprite> as *const () as usize,
            begin as *const () as usize,
            buffered as *const () as usize,
            flush as *const () as usize,
            immediate as *const () as usize,
            end as *const () as usize,
            get_matrix::<false> as *const () as usize,
            set_matrix::<false> as *const () as usize,
            get_matrix::<true> as *const () as usize,
            set_matrix::<true> as *const () as usize,
            get_device as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn D3DX10CreateSprite(
    device: Object,
    size: u32,
    out: *mut Object,
) -> HRESULT {
    if !writable(out) || device.is_null() {
        return INVALID;
    }
    let device = match retain(device) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let batch = if size == 0 {
        MAX_BATCH
    } else {
        MAX_BATCH.min(size as usize)
    };
    let state = State {
        flags: None,
        view: Matrix::identity(),
        projection: Matrix::identity(),
        queue: Vec::new(),
        capture: None,
        renderer: None,
    };
    let sprite = Sprite {
        device,
        batch,
        state: Mutex::new(Some(state)),
    };
    if !writable(out) {
        return INVALID;
    }
    out.write_unaligned(ComObj::new(table(), sprite).cast());
    S_OK
}

// Independent shaders for this helper. DXC promotes SM4 source to the
// profile supported by the D3D10 backend. A sealed runtime must still
// refuse runtime compilation.
const VS: &str = r#"
cbuffer Camera : register(b0) { row_major float4x4 viewProjection; }
struct Vertex { float4 position : SV_Position; float4 tex : TEXCOORD; float4 tint : COLOR; };
Vertex main(float4 p : POSITION, float4 uv : TEXCOORD, float4 rgba : COLOR) {
    Vertex o;
    o.position = mul(p, viewProjection);
    o.tex = uv;
    o.tint = rgba;
    return o;
}"#;
const PS: &str = r#"
Texture2D<float4> image : register(t0);
SamplerState linearClamp : register(s0);
float4 main(float4 uv : TEXCOORD, float4 tint : COLOR) : SV_Target {
    return tint * image.Sample(linearClamp, uv.xy);
}"#;
const PS_ARRAY: &str = r#"
Texture2DArray<float4> image : register(t0);
SamplerState linearClamp : register(s0);
float4 main(float4 uv : TEXCOORD, float4 tint : COLOR) : SV_Target {
    return tint * image.Sample(linearClamp, uv.xyz);
}"#;

fn compile(source: &str, target: &str) -> Result<Vec<u8>> {
    match compile_preprocessed(source, "sprite.hlsl", "main", target, 0, 0, false) {
        Ok((bytes, _)) => Ok(bytes),
        Err(e) => {
            log::warn!("D3DX10Sprite {target} compilation failed: {e}");
            Err(E_FAIL)
        }
    }
}

pub(super) unsafe fn invoke(device: Object, slot: usize, args: &[u64]) -> Result<HRESULT> {
    let method = checked_method(device, slot)?;
    let mut params = [0; 7];
    if args.len() > 7 {
        return Err(E_INVALIDARG);
    }
    params[..args.len()].copy_from_slice(args);
    let [a, b, c, d, e, f, g] = params;
    Ok(crate::call_guest8(method, device as u64, a, b, c, d, e, f, g) as HRESULT)
}
pub(super) unsafe fn create(device: Object, slot: usize, args: &[u64]) -> Result<ComPtr> {
    if args.len() >= 7 {
        return Err(E_INVALIDARG);
    }
    let mut params = [0; 7];
    params[..args.len()].copy_from_slice(args);
    let mut output: Object = null_mut();
    params[args.len()] = &mut output as *mut _ as u64;
    let hr = invoke(device, slot, &params)?;
    if hr < 0 {
        return Err(hr);
    }
    if output.is_null() {
        return Err(E_FAIL);
    }
    checked_method(output, 1)?;
    checked_method(output, 2)?;
    ComPtr::from_raw(output).ok_or(E_FAIL)
}

unsafe fn buffer(
    device: Object,
    size: usize,
    bind_flags: u32,
    initial: *const c_void,
) -> Result<ComPtr> {
    let desc = D3D10_BUFFER_DESC {
        byte_width: size as u32,
        bind_flags,
        ..Default::default()
    };
    let data = D3D10_SUBRESOURCE_DATA {
        sys_mem: initial,
        ..Default::default()
    };
    let init = if initial.is_null() {
        0
    } else {
        &data as *const _ as u64
    };
    create(device, 71, &[&desc as *const _ as u64, init])
}

struct Renderer {
    vertices: ComPtr,
    indices: ComPtr,
    layout: ComPtr,
    camera: ComPtr,
    vs: ComPtr,
    ps: ComPtr,
    ps_array: Option<ComPtr>,
    sampler: ComPtr,
}

impl Renderer {
    unsafe fn new(device: Object, batch: usize) -> Result<Self> {
        // Bind only after all shaders, views and buffers are valid.
        for slot in [3, 4, 5, 6, 7, 8, 11, 12, 13, 17, 18, 34, 71, 78, 79, 82, 86] {
            checked_method(device, slot)?;
        }
        let vertex = compile(VS, "vs_4_0")?;
        let pixel = compile(PS, "ps_4_0")?;
        let elements = [c"POSITION", c"TEXCOORD", c"COLOR"].map(|name| D3D11_INPUT_ELEMENT_DESC {
            SemanticName: name.as_ptr().cast(),
            SemanticIndex: 0,
            Format: 2,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        });
        let mut elements = elements;
        elements[1].AlignedByteOffset = 16;
        elements[2].AlignedByteOffset = 32;
        let layout = create(
            device,
            78,
            &[
                elements.as_ptr() as u64,
                3,
                vertex.as_ptr() as u64,
                vertex.len() as u64,
            ],
        )?;
        let vs = create(device, 79, &[vertex.as_ptr() as u64, vertex.len() as u64])?;
        let ps = create(device, 82, &[pixel.as_ptr() as u64, pixel.len() as u64])?;
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: 0x14,
            AddressU: 3,
            AddressV: 3,
            AddressW: 3,
            MaxAnisotropy: 1,
            ComparisonFunc: 1,
            ..Default::default()
        };
        let sampler = create(device, 86, &[&sampler_desc as *const _ as u64])?;
        let triangles = (0..batch as u16)
            .flat_map(|i| [0, 1, 2, 1, 3, 2].map(|corner| 4 * i + corner))
            .collect::<Vec<u16>>();
        let indices = buffer(device, triangles.len() * 2, 2, triangles.as_ptr().cast())?;
        let vertices = buffer(device, batch * 4 * size_of::<Vertex>(), 1, std::ptr::null())?;
        let camera = buffer(device, size_of::<Matrix>(), 4, std::ptr::null())?;
        Ok(Self {
            vertices,
            indices,
            layout,
            camera,
            vs,
            ps,
            ps_array: None,
            sampler,
        })
    }

    unsafe fn bind(&self, device: Object, camera: &Matrix) -> Result<()> {
        let stride = size_of::<Vertex>() as u32;
        let offset = 0u32;
        let vertices = self.vertices.as_ptr();
        let constant = self.camera.as_ptr();
        let sampler = self.sampler.as_ptr();
        invoke(device, 11, &[self.layout.as_ptr() as u64])?;
        invoke(device, 18, &[4])?;
        invoke(
            device,
            12,
            &[
                0,
                1,
                &vertices as *const _ as u64,
                &stride as *const _ as u64,
                &offset as *const _ as u64,
            ],
        )?;
        invoke(device, 13, &[self.indices.as_ptr() as u64, 57, 0])?;
        invoke(
            device,
            34,
            &[constant as u64, 0, 0, camera as *const _ as u64, 0, 0],
        )?;
        invoke(device, 3, &[0, 1, &constant as *const _ as u64])?;
        invoke(device, 7, &[self.vs.as_ptr() as u64])?;
        invoke(device, 17, &[0])?;
        invoke(device, 6, &[0, 1, &sampler as *const _ as u64])?;
        Ok(())
    }

    unsafe fn draw(
        &mut self,
        device: Object,
        batch: usize,
        camera: &Matrix,
        draws: &[Draw],
    ) -> Result<()> {
        let mut arrays = std::collections::HashMap::new();
        for draw in draws {
            let view = draw.item.texture;
            if view == 0 {
                continue;
            }
            let slices = if let Some(&slices) = arrays.get(&view) {
                slices
            } else {
                let mut desc = D3D10_SHADER_RESOURCE_VIEW_DESC::default();
                invoke(view as Object, 8, &[&mut desc as *mut _ as u64])?;
                let slices = match desc.view_dimension {
                    4 => None,
                    5 => Some(desc.union_words[3]),
                    _ => return Err(E_NOTIMPL),
                };
                arrays.insert(view, slices);
                slices
            };
            if let Some(count) = slices {
                if draw.item.index >= count {
                    return Err(E_INVALIDARG);
                }
                if self.ps_array.is_none() {
                    let code = compile(PS_ARRAY, "ps_4_0")?;
                    self.ps_array = Some(create(
                        device,
                        82,
                        &[code.as_ptr() as u64, code.len() as u64],
                    )?);
                }
            }
        }
        // UpdateSubresource without a region reads the *whole* vertex
        // buffer. Even the last partial batch therefore owns batch*4 slots.
        let mut vertices = vec![Vertex::default(); batch * 4];
        self.bind(device, camera)?;
        for chunk in draws.chunks(batch) {
            for (dest, sprite) in vertices.chunks_exact_mut(4).zip(chunk) {
                dest.copy_from_slice(&mesh(&sprite.item));
            }
            invoke(
                device,
                34,
                &[
                    self.vertices.as_ptr() as u64,
                    0,
                    0,
                    vertices.as_ptr() as u64,
                    0,
                    0,
                ],
            )?;

            let mut first = 0;
            while first < chunk.len() {
                let view = chunk[first].item.texture;
                let mut end = first + 1;
                while end < chunk.len() && chunk[end].item.texture == view {
                    end += 1;
                }
                let shader = if arrays.get(&view).is_some_and(Option::is_some) {
                    self.ps_array.as_ref().ok_or(E_FAIL)?
                } else {
                    &self.ps
                };
                invoke(device, 5, &[shader.as_ptr() as u64])?;
                invoke(device, 4, &[0, 1, &view as *const _ as u64])?;
                invoke(
                    device,
                    8,
                    &[((end - first) * 6) as u64, (first * 6) as u64, 0],
                )?;
                first = end;
            }
        }
        Ok(())
    }
}

impl State {
    unsafe fn draw(&mut self, sprite: &Sprite, draws: &mut [Draw], flags: u32) -> Result<()> {
        if draws.is_empty() {
            return Ok(());
        }
        let mut camera = Matrix::identity();
        matrix_multiply(&mut camera, &self.view, &self.projection);
        sort(draws, flags, &camera);
        let device = sprite.device.as_ptr();
        let renderer = match self.renderer.as_mut() {
            Some(r) => r,
            None => self.renderer.insert(Renderer::new(device, sprite.batch)?),
        };
        renderer.draw(device, sprite.batch, &camera, draws)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;

    fn draw(x: f32, z: f32, texture: usize) -> Draw {
        let mut world = Matrix::identity();
        world.m[3] = [x, 0., z, 1.];
        Draw {
            item: Item {
                world,
                texture,
                uv: [0.25, 0.125],
                span: [0.5, 0.5],
                color: [0.5, 1., 1., 1.],
                index: 3,
            },
            _texture: None,
        }
    }

    #[test]
    fn quad_winding_texture_coordinates_and_stable_depth() {
        let mut v = [
            draw(1., 1., 5),
            draw(2., 0.1, 4),
            draw(3., 1., 5),
            draw(4., 1., 3),
        ];
        let quad = mesh(&v[0].item);
        assert_eq!(quad[0].position, [0.5, -0.5, 1., 1.]);
        assert_eq!(quad[3].position, [1.5, 0.5, 1., 1.]);
        assert_eq!(quad[1].texcoord, [0.25, 0.125, 3., 0.]);
        assert_eq!(quad[2].texcoord, [0.75, 0.625, 3., 0.]);
        sort(&mut v, BACK_FIRST | SORT_TEXTURE, &Matrix::identity());
        assert_eq!(v.each_ref().map(|d| d.item.world.m[3][0]), [4., 1., 3., 2.]);
        sort(&mut v, FRONT_FIRST, &Matrix::identity());
        assert_eq!(v[0].item.world.m[3][0], 2.);
    }

    #[test]
    fn sprite_transactions_and_texture_ownership() {
        unsafe {
            static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
            let vt = register_vtable_once(&TABLE, || {
                [
                    0,
                    com_add_ref::<()> as *const () as usize,
                    com_release::<()> as *const () as usize,
                ]
            });
            let device = ComObj::new(vt, ()).cast();
            let texture = ComObj::new(vt, ());
            let mut out = 0x1234 as Object;
            assert_eq!(D3DX10CreateSprite(null_mut(), 0, &mut out), INVALID);
            assert_eq!(out as usize, 0x1234);
            assert_eq!(D3DX10CreateSprite(device, u32::MAX, &mut out), S_OK);
            let this = out as This;
            assert_eq!(ComObj::inner(this).batch, MAX_BATCH);
            let mut unaligned = [0xadu8; 66];
            let matrix = unaligned.as_mut_ptr().add(1).cast::<Matrix>();
            assert_eq!(get_matrix::<true>(this, matrix), S_OK);
            assert_eq!(matrix.read_unaligned(), Matrix::identity());
            assert_eq!(set_matrix::<false>(this, matrix), S_OK);
            assert_eq!((unaligned[0], unaligned[65]), (0xad, 0xad));
            assert_eq!(flush(this), E_FAIL);
            assert_eq!(begin(this, 0), S_OK);
            assert_eq!(begin(this, 0), E_FAIL);
            assert_eq!(end(this), S_OK);
            assert_eq!(end(this), E_FAIL);

            assert_eq!(begin(this, RETAIN), S_OK);
            let item = draw(0., 0., texture as usize).item;
            assert_eq!(buffered(this, &item, 1), S_OK);
            assert_eq!(ComObj::ref_count(texture), 2);
            assert_eq!(immediate(this, &item, 1, 1, 0), E_INVALIDARG);
            assert_eq!(com_call_release(out), 0);
            assert_eq!(ComObj::release(texture), 0);
            assert_eq!(com_call_release(device), 0);
        }
    }
}
