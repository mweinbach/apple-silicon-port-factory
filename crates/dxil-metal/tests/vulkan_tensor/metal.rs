//! Real device checks use only previously compiled libraries and saved layouts.
use super::*;
use dxil_metal::{vulkan_shader::program::load_library, vulkan_store::digest, ShaderCache};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use serde_json::Value;
use std::{collections::BTreeMap, ptr::NonNull};

type Device = ProtocolObject<dyn MTLDevice>;
type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

pub fn device() -> Retained<Device> {
    assert_eq!(std::env::var("PORT_SHADER_BACKEND").unwrap(), "cache-only");
    assert_eq!(std::env::var("PORT_SHADER_CACHE_FALLBACK").unwrap(), "0");
    let device = MTLCreateSystemDefaultDevice().expect("physical Metal device required");
    eprintln!("Metal device {}", device.name());
    device
}

fn buffer(device: &Device, data: &[u8]) -> Buffer {
    let b = device
        .newBufferWithLength_options(data.len(), MTLResourceOptions::StorageModeShared)
        .unwrap();
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), b.contents().as_ptr().cast(), data.len());
    }
    b
}

fn texture(device: &Device, w: usize, h: usize, usage: MTLTextureUsage) -> Texture {
    let d = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA8Unorm,
            w,
            h,
            false,
        )
    };
    d.setUsage(usage);
    d.setStorageMode(MTLStorageMode::Shared);
    device.newTextureWithDescriptor(&d).unwrap()
}

fn complete(cb: &ProtocolObject<dyn MTLCommandBuffer>) {
    cb.commit();
    cb.waitUntilCompleted();
    assert_eq!(
        cb.status(),
        MTLCommandBufferStatus::Completed,
        "{:?}",
        cb.error()
    );
}

struct Stage {
    function: Retained<ProtocolObject<dyn MTLFunction>>,
    reflection: Value,
    layout: Interface,
}

impl Stage {
    fn open(device: &Device, cache: &ShaderCache, name: &str) -> Self {
        let record = offline::read(name);
        let key = u128::from_str_radix(record["key"].as_str().unwrap(), 16).unwrap();
        let shader = sm::load_cached(cache, key).unwrap();
        assert_eq!(digest(&shader.metallib), record["library"]);
        let reflection: Value = serde_json::from_str(&shader.reflection.json).unwrap();
        assert_eq!(reflection, record["reflection"]);
        let layout =
            Interface::parse(reflection["requirements"][REQUIREMENT].as_str().unwrap()).unwrap();
        let lib = load_library(device, &shader.metallib).unwrap();
        let function = lib
            .newFunctionWithName(&NSString::from_str(&shader.function_name))
            .unwrap();
        Self {
            function,
            reflection,
            layout,
        }
    }

    fn bind(
        &self,
        device: &Device,
        mut data: impl FnMut(u32, u32) -> View,
        push: &[u8],
    ) -> Bindings {
        let mut buffers = BTreeMap::new();
        let mut views = Vec::new();
        let mut sizes = vec![0; self.layout.sizes_word_count as usize];
        for b in &self.layout.buffers {
            let v = data(b.set, b.binding);
            let packed = b
                .pack(v.format, &v.shape, v.strides.as_deref(), &v.data)
                .unwrap();
            sizes[b.size_index as usize] = packed.len() as u32;
            assert!(buffers.insert(b.buffer, buffer(device, &packed)).is_none());
            views.push((
                b.buffer,
                b.payload_offset_bytes as usize,
                packed,
                b.writable,
            ));
        }
        assert!(buffers
            .insert(self.layout.sizes_buffer, buffer(device, &bytes(&sizes)))
            .is_none());
        assert_eq!(self.reflection["push_constant_size"], push.len());
        if !push.is_empty() {
            let slot =
                u8::try_from(self.reflection["push_constant_buffer"].as_u64().unwrap()).unwrap();
            assert!(buffers.insert(slot, buffer(device, push)).is_none());
        }
        Bindings { buffers, views }
    }

    fn dispatch(&self, device: &Device, b: &Bindings, w: usize, h: usize, image: Option<&Texture>) {
        let pso = device
            .newComputePipelineStateWithFunction_error(&self.function)
            .unwrap();
        let queue = device.newCommandQueue().unwrap();
        let cb = queue.commandBuffer().unwrap();
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(&pso);
        let [x, y, z]: [usize; 3] =
            serde_json::from_value(self.reflection["workgroup_size"].clone()).unwrap();
        assert_eq!(z, 1);
        let size = |width, height| MTLSize {
            width,
            height,
            depth: 1,
        };
        unsafe {
            for (&slot, buf) in &b.buffers {
                enc.setBuffer_offset_atIndex(Some(buf), 0, slot as usize);
            }
            if let Some(tex) = image {
                let binding = self.reflection["bindings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["metal"] == "texture")
                    .unwrap();
                assert_eq!(binding["set"], 0);
                assert_eq!(binding["binding"], self.layout.buffers.len());
                enc.setTexture_atIndex(Some(tex), binding["index"].as_u64().unwrap() as usize);
            }
            enc.dispatchThreadgroups_threadsPerThreadgroup(
                size(w.div_ceil(x), h.div_ceil(y)),
                size(x, y),
            );
        }
        enc.endEncoding();
        complete(&cb);
    }
}

struct View {
    format: Format,
    shape: Vec<u32>,
    strides: Option<Vec<u64>>,
    data: Vec<u8>,
}
struct Bindings {
    buffers: BTreeMap<u8, Buffer>,
    views: Vec<(u8, usize, Vec<u8>, bool)>,
}

impl Bindings {
    fn result(&self) -> Option<Vec<u8>> {
        let mut output = None;
        for (slot, offset, initial, writable) in &self.views {
            let b = &self.buffers[slot];
            let data = unsafe {
                std::slice::from_raw_parts(b.contents().as_ptr().cast::<u8>(), b.length())
            };
            assert_eq!(data[..*offset], initial[..*offset]);
            if *writable {
                assert!(output.replace(data[*offset..].to_vec()).is_none());
            } else {
                assert_eq!(data, initial);
            }
        }
        output
    }
}

fn edges(set: u32, binding: u32) -> View {
    let (shape, data) = match (set, binding) {
        (3, 7) => (vec![2, 3], vec![10, 11, 12, 999, 999, 20, 21, 22, 999, 999]),
        (2, 9) => (vec![2, 4], vec![99; 10]),
        _ => panic!("unexpected descriptor"),
    };
    View {
        format: Format::R32Sint,
        shape,
        strides: Some(vec![20, 4]),
        data: bytes(&data),
    }
}

fn check_edges(b: &Bindings) {
    let replacement = (-77i32) as u32;
    // Includes untouched row padding, untouched first element, both replacement
    // modes, signed coordinates crossing zero, unsigned overflow and size query.
    assert_eq!(
        b.result().unwrap(),
        bytes(&[
            99,
            replacement,
            20,
            21,
            99,
            0,
            3,
            replacement,
            replacement,
            99
        ])
    );
}

fn draw(device: &Device, vs: &Stage, fs: &Stage) {
    let vertex = vs.bind(device, edges, &[]);
    let fragment = fs.bind(device, edges, &[]);
    let desc = MTLRenderPipelineDescriptor::new();
    desc.setVertexFunction(Some(&vs.function));
    desc.setFragmentFunction(Some(&fs.function));
    let color = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    color.setPixelFormat(MTLPixelFormat::RGBA8Unorm);
    color.setWriteMask(MTLColorWriteMask::empty());
    let pso = device
        .newRenderPipelineStateWithDescriptor_error(&desc)
        .unwrap();
    let image = texture(device, 1, 1, MTLTextureUsage::RenderTarget);
    let pass = MTLRenderPassDescriptor::new();
    unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) }.setTexture(Some(&image));
    let queue = device.newCommandQueue().unwrap();
    let cb = queue.commandBuffer().unwrap();
    let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
    enc.setRenderPipelineState(&pso);
    unsafe {
        for (&slot, b) in &vertex.buffers {
            enc.setVertexBuffer_offset_atIndex(Some(b), 0, slot as usize);
        }
        for (&slot, b) in &fragment.buffers {
            enc.setFragmentBuffer_offset_atIndex(Some(b), 0, slot as usize);
        }
        enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Point, 0, 1);
    }
    enc.endEncoding();
    complete(&cb);
    check_edges(&vertex);
    check_edges(&fragment);
}

pub fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}
fn rgb(w: usize, h: usize, data: &[f32]) -> View {
    View {
        format: Format::R32Sfloat,
        shape: vec![1, h as u32, w as u32, 3],
        strides: None,
        data: floats(data),
    }
}

fn pattern(device: &Device, pre: &Stage, w: usize, h: usize) -> Vec<u8> {
    let t = 0.37f32;
    let dst = vec![-7.; w * h * 3];
    let b = pre.bind(
        device,
        |set, slot| {
            assert_eq!((set, slot), (0, 0));
            rgb(w, h, &dst)
        },
        &t.to_le_bytes(),
    );
    pre.dispatch(device, &b, w, h, None);
    let mut expected = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let (x, y) = (x as f32 / 5., y as f32 / 5.);
            let v = (x + t).sin() + (y + t).sin() + (x + y + t).cos();
            for threshold in [0., 1., 2.] {
                assert!((v - threshold).abs() > 1e-5);
                expected.push(if v >= threshold { 1. } else { 0. });
            }
        }
    }
    let actual = b.result().unwrap();
    assert_eq!(actual, floats(&expected));
    actual
}

fn rotate(device: &Device, post: &Stage, w: usize, h: usize, src: &[f32]) {
    let dst = vec![-7.; w * h * 3];
    let angle = 0.42f32;
    let b = post.bind(
        device,
        |set, slot| {
            assert_eq!(set, 0);
            rgb(w, h, if slot == 0 { src } else { &dst })
        },
        &angle.to_le_bytes(),
    );
    post.dispatch(device, &b, w, h, None);
    let mut rotated = Vec::new();
    let (cx, cy) = (w as f32 / 2., h as f32 / 2.);
    for y in 0..h {
        for x in 0..w {
            let (x, y) = (x as f32 - cx, y as f32 - cy);
            let sx = x * angle.cos() - y * angle.sin() + cx;
            let sy = x * angle.sin() + y * angle.cos() + cy;
            // GLSL Round leaves the tie direction unspecified. Avoid ties here.
            for v in [sx, sy] {
                assert!((v.fract().abs() - 0.5).abs() > 1e-5);
            }
            let ix = sx.round().clamp(0., (w - 1) as f32) as usize;
            let iy = sy.round().clamp(0., (h - 1) as f32) as usize;
            let start = (iy * w + ix) * 3;
            rotated.extend_from_slice(&src[start..start + 3]);
        }
    }
    assert_eq!(b.result().unwrap(), floats(&rotated));
}

fn visualize(device: &Device, stage: &Stage, n: usize) {
    let (w, h) = (1007usize, 211usize);
    let (tw, th) = (w.next_multiple_of(8), h.next_multiple_of(8));
    let sizes = [(11usize, 7usize), (13, 17), (19, 23)];
    let color = |j: usize, x: usize, y: usize| {
        [
            (11 * x + j) as u8,
            (7 * y + 2 * j) as u8,
            (x + 3 * y + 61 * j) as u8,
            255,
        ]
    };
    let b = stage.bind(
        device,
        |set, slot| {
            assert_eq!(set, 0);
            let j = slot as usize;
            let (iw, ih) = sizes[j];
            let mut pixels = Vec::new();
            for y in 0..ih {
                for x in 0..iw {
                    pixels.extend(color(j, x, y)[..3].iter().map(|&v| v as f32 / 255.));
                }
            }
            rgb(iw, ih, &pixels)
        },
        &bytes(&[w as u32, h as u32]),
    );
    let tex = texture(device, tw, th, MTLTextureUsage::ShaderWrite);
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: tw,
            height: th,
            depth: 1,
        },
    };
    let mut data = vec![0x59u8; tw * th * 4];
    unsafe {
        tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region,
            0,
            NonNull::new(data.as_mut_ptr().cast()).unwrap(),
            tw * 4,
        );
    }
    stage.dispatch(device, &b, w, h, Some(&tex));
    assert!(b.result().is_none());
    data.fill(0);
    unsafe {
        tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(data.as_mut_ptr().cast()).unwrap(),
            tw * 4,
            region,
            0,
        );
    }
    let top = h / 2 - 100;
    for y in 0..th {
        for x in 0..tw {
            let mut expected = if x >= w || y >= h {
                [0x59; 4]
            } else {
                [0, 0, 0, 255]
            };
            for (j, &(iw, ih)) in sizes[..n].iter().enumerate() {
                let left = w / 2 - (n - 1) * 200 - 100 + 400 * j;
                if (left..left + 200).contains(&x) && (top..top + 200).contains(&y) {
                    let sample = |p: usize, size: usize| ((p as f32 / 200.) * size as f32) as usize;
                    expected = color(j, sample(x - left, iw), sample(y - top, ih));
                }
            }
            let offset = 4 * (y * tw + x);
            assert_eq!(
                data[offset..offset + 4],
                expected,
                "{n} tensors at ({x},{y})"
            );
        }
    }
    eprintln!(
        "{n} tensors: {} RGBA pixels matched, including untouched excess threads",
        tw * th
    );
}

#[test]
#[ignore = "run the offline producer first, then use a fresh cache-only Metal process"]
fn replay_tensor_stages() {
    let device = device();
    let cache = offline::cache();
    assert!(sm::load_cached(&cache, 0).is_err());
    let stage = |name| Stage::open(&device, &cache, name);
    let compute = stage("edges");
    let b = compute.bind(&device, edges, &[]);
    compute.dispatch(&device, &b, 1, 1, None);
    check_edges(&b);
    draw(&device, &stage("vertex"), &stage("fragment"));
    eprintln!("authored compute, vertex and fragment edge accesses matched");
    let (w, h) = (19usize, 13usize);
    pattern(&device, &stage("pre"), w, h);
    let src: Vec<f32> = (0..w * h * 3).map(|i| i as f32 - 50.).collect();
    rotate(&device, &stage("post"), w, h, &src);
    eprintln!("pre and post: {} float elements each matched", w * h * 3);
    visualize(&device, &stage("two"), 2);
    visualize(&device, &stage("three"), 3);
    assert_eq!(cache.stats().disk_hits, 7);
    assert_eq!(cache.stats().compiles, 0);
    eprintln!("7 shader disk hits, 0 compiles, missing key rejected");
}

#[test]
#[ignore = "requires both offline producers and a fresh cache-only Metal process"]
fn replay_stage_graph_sequence() {
    let device = device();
    let cache = offline::cache();
    // Each step waits for completion and transfers the actual preceding
    // output, stripping or rebuilding the shader header at the boundary.
    let input = pattern(&device, &Stage::open(&device, &cache, "pre"), 20, 20);
    let filtered = graph_device::filter_pattern(&device, &input);
    rotate(
        &device,
        &Stage::open(&device, &cache, "post"),
        20,
        20,
        &filtered,
    );
    assert_eq!(cache.stats().disk_hits, 2);
    assert_eq!(cache.stats().compiles, 0);
    eprintln!(
        "pre -> convolution -> post: 1200 values matched at each boundary, two further disk hits"
    );
}
