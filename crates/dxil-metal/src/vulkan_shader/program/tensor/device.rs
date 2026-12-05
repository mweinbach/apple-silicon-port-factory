//! Synchronous reference host for the dense buffer interface. All pipelines
//! come from the supplied library. No MSL generation or compiler at replay.

use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;

pub struct Pipeline {
    plan: Interface,
    states: Vec<Retained<ProtocolObject<dyn MTLComputePipelineState>>>,
}

pub struct Output {
    pub set: u32,
    pub binding: u32,
    pub shape: Shape,
    pub bytes: Vec<u8>,
}

pub struct Execution {
    pub outputs: Vec<Output>,
    /// Zero-based dispatch indices that violated integer REQUIRE conditions.
    /// If nonempty, TOSA calls the graph result unpredictable. Output bytes
    /// are diagnostic only, including when another implementation agrees.
    pub unpredictable_dispatches: Vec<usize>,
}

pub fn link(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    functions: &[Function],
    interface: &serde_json::Value,
) -> Result<()> {
    Pipeline::new(device, library, functions, interface).map(drop)
}

fn fail(s: impl std::fmt::Display) -> Failure {
    Failure::Compiler(format!("ARM graph Metal: {s}"))
}

fn allocate(
    device: &ProtocolObject<dyn MTLDevice>,
    len: usize,
    data: Option<&[u8]>,
) -> Result<Buffer> {
    if len == 0 || len > device.maxBufferLength() {
        return Err(unsupported("device buffer length"));
    }
    let b = device
        .newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared)
        .ok_or_else(|| fail(format!("allocate {len} bytes")))?;
    if let Some(bytes) = data {
        if bytes.len() != len {
            return Err(invalid("buffer initializer length"));
        }
        // Fresh, exclusively owned shared buffer. No commands have been encoded.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), b.contents().as_ptr().cast(), len) };
    }
    Ok(b)
}

fn read(buffer: &Buffer) -> Vec<u8> {
    // Only called after successful completion, before releasing the buffer.
    unsafe {
        std::slice::from_raw_parts(buffer.contents().as_ptr().cast::<u8>(), buffer.length())
            .to_vec()
    }
}

impl Pipeline {
    pub fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        library: &ProtocolObject<dyn MTLLibrary>,
        functions: &[Function],
        interface: &serde_json::Value,
    ) -> Result<Self> {
        let plan = Interface::parse(interface, functions)?;
        super::super::check_functions(library, functions)?;
        if plan
            .tensors
            .values()
            .any(|t| t.bytes as usize > device.maxBufferLength())
        {
            return Err(unsupported("graph exceeds Metal device buffer limit"));
        }
        let mut states = Vec::new();
        for f in functions {
            let kernel = library
                .newFunctionWithName(&NSString::from_str(&f.name))
                .ok_or_else(|| fail("missing graph kernel"))?;
            states.push(
                device
                    .newComputePipelineStateWithFunction_error(&kernel)
                    .map_err(fail)?,
            );
        }
        Ok(Self { plan, states })
    }

    pub fn interface(&self) -> &Interface {
        &self.plan
    }

    /// Materialize typed inputs, external constants, inline data and fresh
    /// intermediates. A separate encoder per dispatch gives tracked shared
    /// buffers a producer/consumer dependency in this command buffer.
    pub fn execute(&self, inputs: &[Input<'_>]) -> Result<Execution> {
        let supplied = self.plan.bind(inputs)?;
        let device = self.states[0].device();
        let mut buffers = BTreeMap::new();
        for (&id, t) in &self.plan.tensors {
            let literal;
            let bytes = match &t.storage {
                Storage::Input { .. } | Storage::GraphConstant { .. } => Some(supplied[&id]),
                Storage::Literal { bits } => {
                    let width = t.shape.element.bytes() as usize;
                    literal = bits
                        .iter()
                        .flat_map(|v| v.to_le_bytes().into_iter().take(width))
                        .collect::<Vec<_>>();
                    Some(literal.as_slice())
                }
                Storage::Output { .. } | Storage::Temporary => None,
            };
            buffers.insert(id, allocate(&device, t.bytes as usize, bytes)?);
        }
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| fail("create queue"))?;
        let cb = queue
            .commandBuffer()
            .ok_or_else(|| fail("create command buffer"))?;
        let mut flags = Vec::new();
        for (i, (step, state)) in self.plan.dispatches.iter().zip(&self.states).enumerate() {
            let flag = step
                .unpredictable_flag_buffer
                .map(|slot| allocate(&device, 4, Some(&[0; 4])).map(|b| (slot, b)))
                .transpose()?;
            let encoder = cb
                .computeCommandEncoder()
                .ok_or_else(|| fail("create compute encoder"))?;
            encoder.setComputePipelineState(state);
            // seal() proved every slot, type, length and producer. Buffers
            // remain alive through completion and all offsets are zero.
            unsafe {
                for (slot, id) in step.buffers.iter().enumerate() {
                    encoder.setBuffer_offset_atIndex(Some(&buffers[id]), 0, slot);
                }
                if let Some((slot, b)) = flag {
                    encoder.setBuffer_offset_atIndex(Some(&b), 0, slot as usize);
                    flags.push((i, b));
                }
                let size = |width| MTLSize {
                    width,
                    height: 1,
                    depth: 1,
                };
                let width = state.maxTotalThreadsPerThreadgroup().min(128);
                encoder.dispatchThreadgroups_threadsPerThreadgroup(
                    size((step.threads_x as usize).div_ceil(width)),
                    size(width),
                );
            }
            encoder.endEncoding();
        }
        cb.commit();
        cb.waitUntilCompleted();
        if cb.status() != MTLCommandBufferStatus::Completed {
            return Err(fail(format!("dispatch failed: {:?}", cb.error())));
        }
        let unpredictable_dispatches = flags
            .iter()
            .filter_map(|(i, b)| (read(b) != [0; 4]).then_some(*i))
            .collect();
        let mut outputs = BTreeMap::new();
        for (&id, t) in &self.plan.tensors {
            if let Storage::Output {
                index,
                set,
                binding,
                ..
            } = t.storage
            {
                outputs.insert(
                    index,
                    Output {
                        set,
                        binding,
                        shape: t.shape.clone(),
                        bytes: read(&buffers[&id]),
                    },
                );
            }
        }
        Ok(Execution {
            outputs: outputs.into_values().collect(),
            unpredictable_dispatches,
        })
    }
}
