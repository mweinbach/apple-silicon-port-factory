//! Metal 4 objects shared by the standalone program hosts.

use super::Failure;
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::{ptr::NonNull, sync::mpsc};

type Result<T> = std::result::Result<T, Failure>;

fn fail(what: &str, why: impl std::fmt::Display) -> Failure {
    Failure::Compiler(format!("{what}: {why}"))
}

/// Links functions of offline libraries. It never sees source code.
pub(super) struct Compiler(Retained<Obj<dyn MTL4Compiler>>);

impl Compiler {
    pub(super) fn new(device: &Obj<dyn MTLDevice>) -> Result<Self> {
        if !device.supportsFamily(MTLGPUFamily::Metal4) {
            return Err(Failure::Unsupported("programs need a Metal 4 device".into()));
        }
        device
            .newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new())
            .map(Self)
            .map_err(|e| fail("Metal 4 compiler", e))
    }

    pub(super) fn compute(
        &self,
        library: &Obj<dyn MTLLibrary>,
        name: &str,
    ) -> Result<Retained<Obj<dyn MTLComputePipelineState>>> {
        let desc = MTL4ComputePipelineDescriptor::new();
        desc.setComputeFunctionDescriptor(Some(&function(library, name)));
        self.0
            .newComputePipelineStateWithDescriptor_compilerTaskOptions_error(&desc, None)
            .map_err(|e| fail(&format!("link {name:?}"), e))
    }

    pub(super) fn render(
        &self,
        desc: &MTL4PipelineDescriptor,
    ) -> Result<Retained<Obj<dyn MTLRenderPipelineState>>> {
        self.0
            .newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(desc, None)
            .map_err(|e| fail("link render pipeline", e))
    }
}

/// Reference an export of an offline library.
pub fn function(
    library: &Obj<dyn MTLLibrary>,
    name: &str,
) -> Retained<MTL4LibraryFunctionDescriptor> {
    let f = MTL4LibraryFunctionDescriptor::new();
    f.setLibrary(Some(library));
    f.setName(Some(&NSString::from_str(name)));
    f
}

pub fn table(
    device: &Obj<dyn MTLDevice>,
    buffers: usize,
    textures: usize,
    samplers: usize,
) -> Result<Retained<Obj<dyn MTL4ArgumentTable>>> {
    let desc = MTL4ArgumentTableDescriptor::new();
    desc.setInitializeBindings(true);
    desc.setMaxBufferBindCount(buffers);
    desc.setMaxTextureBindCount(textures);
    desc.setMaxSamplerStateBindCount(samplers);
    device
        .newArgumentTableWithDescriptor_error(&desc)
        .map_err(|e| fail("argument table", e))
}

pub fn residency(device: &Obj<dyn MTLDevice>) -> Result<Retained<Obj<dyn MTLResidencySet>>> {
    device
        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
        .map_err(|e| fail("residency set", e))
}

/// Record one command buffer, submit it with `resident`, and wait for completion.
pub fn run(
    device: &Obj<dyn MTLDevice>,
    resident: &Obj<dyn MTLResidencySet>,
    encode: impl FnOnce(&Obj<dyn MTL4CommandBuffer>) -> Result<()>,
) -> Result<()> {
    resident.commit();
    let queue = device.newMTL4CommandQueue().ok_or_else(|| fail("create", "queue"))?;
    let allocator = device.newCommandAllocator().ok_or_else(|| fail("create", "allocator"))?;
    let cb = device.newCommandBuffer().ok_or_else(|| fail("create", "command buffer"))?;
    cb.beginCommandBufferWithAllocator(&allocator);
    cb.useResidencySet(resident);
    let encoded = encode(&cb);
    cb.endCommandBuffer();
    encoded?;
    let (tx, rx) = mpsc::channel();
    let done = block2::RcBlock::new(move |feedback: NonNull<Obj<dyn MTL4CommitFeedback>>| {
        // Metal passes a live feedback object for the duration of the callback.
        let _ = tx.send(unsafe { feedback.as_ref() }.error().map(|e| e.to_string()));
    });
    let options = MTL4CommitOptions::new();
    let mut commit = NonNull::from(&*cb);
    // One live command buffer. The block, buffer and allocator outlive the wait below.
    unsafe {
        options.addFeedbackHandler(&*done as *const _ as *mut _);
        queue.commit_count_options(NonNull::from(&mut commit), 1, &options);
    }
    match rx.recv() {
        Ok(None) => Ok(()),
        Ok(Some(e)) => Err(fail("GPU execution", e)),
        Err(_) => Err(fail("GPU execution", "missing commit feedback")),
    }
}
