//! Cross-library link with the original terrain fragment, including both
//! of its reflected combined samplers. The layers contain distinct colors.
use super::*;
use objc2_foundation::NSCopying;

pub(super) struct Fragment {
    pipeline: Retained<Obj<dyn MTLRenderPipelineState>>,
    table: Retained<Obj<dyn MTL4ArgumentTable>>,
    layers: Texture,
    textures: [usize; 2],
    samplers: [usize; 2],
}

impl Fragment {
    pub(super) fn load(
        device: &Device,
        compiler: &Obj<dyn MTL4Compiler>,
        dir: &Path,
        desc: &MTL4MeshRenderPipelineDescriptor,
    ) -> Self {
        let meta: Value =
            serde_json::from_slice(&fs::read(dir.join("fragment.json")).unwrap()).unwrap();
        let bytes = fs::read(dir.join("fragment.metallib")).unwrap();
        assert_eq!(digest(&bytes), meta["library"]);
        let lib = program::load_library(device, &bytes).unwrap();
        let functions: Vec<Function> = serde_json::from_value(meta["functions"].clone()).unwrap();
        program::check_functions(&lib, &functions).unwrap();
        desc.setFragmentFunctionDescriptor(Some(&super::function(&lib, &functions[0].name)));
        let pipeline = compiler
            .newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(desc, None)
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
            table: metal4::table(device, 0, 128, 16).unwrap(),
            layers,
            textures: [slot("texture", 1), slot("texture", 2)],
            samplers: [slot("sampler", 1), slot("sampler", 2)],
        }
    }

    pub(super) fn bind(
        &self,
        device: &Device,
        resident: &Obj<dyn MTLResidencySet>,
        resources: &Resources,
    ) -> Retained<Obj<dyn MTLSamplerState>> {
        let desc = resources.sampler.copy();
        desc.setSupportArgumentBuffers(true);
        let sampler = device.newSamplerStateWithDescriptor(&desc).unwrap();
        resident.addAllocation(Obj::from_ref(&*self.layers));
        // Same height view as both tessellation stages. The slots were reflected
        // within the table's limits.
        unsafe {
            self.table
                .setTexture_atIndex(resources.image.gpuResourceID(), self.textures[0]);
            self.table
                .setTexture_atIndex(self.layers.gpuResourceID(), self.textures[1]);
            for i in self.samplers {
                self.table.setSamplerState_atIndex(sampler.gpuResourceID(), i);
            }
        }
        // The table stores only an ID, so the caller keeps the sampler for the draw.
        sampler
    }

    pub(super) fn select(&self, enc: &Obj<dyn MTL4RenderCommandEncoder>) {
        enc.setRenderPipelineState(&self.pipeline);
        enc.setArgumentTable_atStages(&self.table, MTLRenderStages::Fragment);
    }
}
