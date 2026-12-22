//! Synchronous reference host for the dense buffer interface. All pipelines
//! come from the supplied library. No MSL generation or compiler at replay.

use super::super::metal4;
use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject};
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
        let compiler = metal4::Compiler::new(device)?;
        let states = functions
            .iter()
            .map(|f| compiler.compute(library, &f.name))
            .collect::<Result<_>>()?;
        Ok(Self { plan, states })
    }

    pub fn interface(&self) -> &Interface {
        &self.plan
    }

    /// Materialize typed inputs, external constants, inline data and fresh
    /// intermediates. A barrier before each later dispatch makes the
    /// producer's writes visible to its consumers.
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
        let resident = metal4::residency(&device)?;
        for b in buffers.values() {
            resident.addAllocation(ProtocolObject::from_ref(&**b));
        }
        let mut flags = Vec::new();
        let mut tables = Vec::with_capacity(self.states.len());
        for (i, step) in self.plan.dispatches.iter().enumerate() {
            let flag = step
                .unpredictable_flag_buffer
                .map(|slot| allocate(&device, 4, Some(&[0; 4])).map(|b| (slot as usize, b)))
                .transpose()?;
            let count = step.buffers.len().max(flag.as_ref().map_or(0, |(slot, _)| slot + 1));
            let table = metal4::table(&device, count, 0, 0)?;
            // seal() proved every slot, type, length and producer. The table
            // covers every slot and all offsets are zero.
            unsafe {
                for (slot, id) in step.buffers.iter().enumerate() {
                    table.setAddress_atIndex(buffers[id].gpuAddress(), slot);
                }
                if let Some((slot, b)) = &flag {
                    table.setAddress_atIndex(b.gpuAddress(), *slot);
                }
            }
            if let Some((_, b)) = flag {
                resident.addAllocation(ProtocolObject::from_ref(&*b));
                flags.push((i, b));
            }
            tables.push(table);
        }
        metal4::run(&device, &resident, |cb| {
            let encoder = cb
                .computeCommandEncoder()
                .ok_or_else(|| fail("create compute encoder"))?;
            for (i, ((step, state), table)) in
                self.plan.dispatches.iter().zip(&self.states).zip(&tables).enumerate()
            {
                if i > 0 {
                    encoder.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                        MTLStages::Dispatch,
                        MTLStages::Dispatch,
                        MTL4VisibilityOptions::Device,
                    );
                }
                encoder.setComputePipelineState(state);
                encoder.setArgumentTable(Some(table));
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
            Ok(())
        })?;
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
