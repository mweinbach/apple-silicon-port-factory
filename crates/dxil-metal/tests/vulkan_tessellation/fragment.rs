//! Cross-library link with the original terrain fragment, including both
//! of its reflected combined samplers. The layers contain distinct colors.
use super::*;

pub(super) struct Fragment {
    pipeline: Retained<Obj<dyn MTLRenderPipelineState>>,
    layers: Texture,
    textures: [usize; 2],
    samplers: [usize; 2],
}

impl Fragment {
    pub(super) fn load(device: &Device, dir: &Path, desc: &MTLRenderPipelineDescriptor) -> Self {
        let meta: Value =
            serde_json::from_slice(&fs::read(dir.join("fragment.json")).unwrap()).unwrap();
        let bytes = fs::read(dir.join("fragment.metallib")).unwrap();
        assert_eq!(digest(&bytes), meta["library"]);
        let lib = program::load_library(device, &bytes).unwrap();
        let functions: Vec<Function> = serde_json::from_value(meta["functions"].clone()).unwrap();
        program::check_functions(&lib, &functions).unwrap();
        desc.setFragmentFunction(Some(&function(&lib, &functions[0].name)));
        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(desc)
            .unwrap();
        let slot = |kind: &str, binding: u32| {
            let rows = meta["bindings"].as_array().unwrap();
            assert_eq!(rows.len(), 4);
            let b = rows
                .iter()
                .find(|r| r["set"] == 0 && r["binding"] == binding && r["metal"] == kind)
                .unwrap();
            assert_eq!(b["combined"], true);
            b["index"].as_u64().unwrap() as usize
        };
        let d = MTLTextureDescriptor::new();
        d.setTextureType(MTLTextureType::Type2DArray);
        d.setPixelFormat(MTLPixelFormat::RGBA32Float);
        // Six one-pixel slices fit the device's 2D array limit.
        unsafe {
            d.setArrayLength(6);
        }
        d.setStorageMode(MTLStorageMode::Shared);
        d.setUsage(MTLTextureUsage::ShaderRead);
        let layers = device.newTextureWithDescriptor(&d).unwrap();
        for i in 0..6 {
            let value: V = if i == 4 {
                [0.25, 0.5, 0.75, 1.]
            } else {
                [i as f32, 1., 0., 1.]
            };
            // One complete pixel in a fresh one-pixel slice.
            unsafe {
                layers.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                    region(1),
                    0,
                    i,
                    NonNull::from(&value).cast(),
                    16,
                    16,
                );
            }
        }
        Self {
            pipeline,
            layers,
            textures: [slot("texture", 1), slot("texture", 2)],
            samplers: [slot("sampler", 1), slot("sampler", 2)],
        }
    }

    pub(super) fn bind(
        &self,
        device: &Device,
        enc: &Obj<dyn MTLRenderCommandEncoder>,
        resources: &Resources,
    ) {
        enc.setRenderPipelineState(&self.pipeline);
        let sampler = device
            .newSamplerStateWithDescriptor(&resources.sampler)
            .unwrap();
        // Same height view as both tessellation stages. The command buffer
        // retains all referenced textures and samplers.
        unsafe {
            enc.setFragmentTexture_atIndex(Some(&resources.image), self.textures[0]);
            enc.setFragmentTexture_atIndex(Some(&self.layers), self.textures[1]);
            for i in self.samplers {
                enc.setFragmentSamplerState_atIndex(Some(&sampler), i);
            }
        }
    }
}
