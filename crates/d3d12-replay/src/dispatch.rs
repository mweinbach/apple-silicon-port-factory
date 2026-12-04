//! Differential replay of one captured direct compute dispatch.
//!
//! Call [Runner::reference] first. Each [Runner::run] creates new resources
//! from the same preimages. A completed dispatch with different bytes returns
//! a [Comparison] with [Comparison::passed] false. Invalid captures,
//! unsupported mappings, and Metal errors return Err instead.

pub use d3d12_metal::metal::dispatch_snapshot::{
    binding_plan, wait_for_capture, Binding, BufferTexture, BufferViewKey, Descriptor, Identity, Kernel,
    Layout, Placement, ResourceImage, Slot, Snapshot, Source, ViewDesc, ViewKey,
};
pub use d3d12_metal::types::ResourceDesc;
use dxil_metal::{
    hash::hash128, BackendKind, CacheConfig, CompileOptions, CompiledShader, CompilerPolicy, RootSignature,
    RootSignatureDesc, ShaderPipeline, ShaderProducer, ShaderStage,
};
pub use dxil_metal::{DescriptorRangeType as Class, FunctionConstant, ResourceLocation, ResourceType};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub offset: usize,
    pub expected: u8,
    pub actual: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceComparison {
    pub bytes: usize,
    pub changed_in_capture: usize,
    pub mismatches: usize,
    pub first: Option<Difference>,
    pub actual_hash: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// Indexed by the same resource ID as Snapshot::resources.
    pub resources: Vec<ResourceComparison>,
}

impl Comparison {
    pub fn passed(&self) -> bool {
        !self.resources.is_empty() && self.resources.iter().all(|r| r.mismatches == 0)
    }
}

impl std::fmt::Display for Comparison {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, r) in self.resources.iter().enumerate() {
            write!(
                f,
                "resource {i} bytes={} changed_in_capture={} mismatches={} hash={:032x}",
                r.bytes, r.changed_in_capture, r.mismatches, r.actual_hash
            )?;
            if let Some(d) = &r.first {
                write!(f, " first_byte={} expected={:#04x} actual={:#04x}", d.offset, d.expected, d.actual)?;
            }
            writeln!(f)?;
        }
        if self.resources.iter().all(|r| r.changed_in_capture == 0) {
            writeln!(f, "WARNING: no bytes changed in the capture. A no-op could also match.")?;
        }
        writeln!(f, "{}", if self.passed() { "MATCH" } else { "MISMATCH" })
    }
}

/// Reuse the same comparison for another executor. Inputs are packed complete
/// postimages, including read-only resources, unmodified mips, and guard bytes.
pub fn compare(snapshot: &Snapshot, actual: &[Vec<u8>]) -> Result<Comparison, String> {
    snapshot.validate()?;
    if actual.len() != snapshot.resources.len() {
        return Err("wrong number of readback images".into());
    }
    let mut resources = Vec::new();
    for (i, (r, bytes)) in snapshot.resources.iter().zip(actual).enumerate() {
        if r.after.len() != bytes.len() {
            return Err(format!("wrong readback size for resource {i}"));
        }
        let mut result = ResourceComparison {
            bytes: bytes.len(),
            changed_in_capture: 0,
            mismatches: 0,
            first: None,
            actual_hash: hash128(bytes),
        };
        for (offset, ((&before, &expected), &actual)) in r.before.iter().zip(&r.after).zip(bytes).enumerate()
        {
            result.changed_in_capture += usize::from(before != expected);
            if expected != actual {
                result.mismatches += 1;
                result.first.get_or_insert(Difference { offset, expected, actual });
            }
        }
        resources.push(result);
    }
    Ok(Comparison { resources })
}

pub struct Runner<'a> {
    snapshot: &'a Snapshot,
}

impl<'a> Runner<'a> {
    pub fn new(snapshot: &'a Snapshot) -> Result<Self, String> {
        snapshot.validate()?;
        Ok(Self { snapshot })
    }

    /// Run the exact recorded library, entry, specialization and compatible ABI.
    /// Requires Metal 4. No DXIL conversion or host shader cache is needed.
    pub fn reference(&self) -> Result<Comparison, String> {
        self.run(&self.snapshot.kernel, Layout::Compatible)
    }

    /// No substitution or fallback on candidate failure.
    pub fn run(&self, kernel: &Kernel, layout: Layout<'_>) -> Result<Comparison, String> {
        compare(self.snapshot, &self.readback(kernel, layout)?)
    }

    /// Obtain actual packed bytes for additional domain-specific checks.
    pub fn readback(&self, kernel: &Kernel, layout: Layout<'_>) -> Result<Vec<Vec<u8>>, String> {
        d3d12_metal::metal::dispatch_snapshot::execute(self.snapshot, kernel, layout)
    }

    /// Compile the embedded original DXIL under the strict native policy.
    /// An explicit backend, including cache-only, still applies. This private
    /// policy does not change the process-global pipeline.
    pub fn compile_native(&self) -> Result<Arc<CompiledShader>, String> {
        self.compile_native_identified().map(|(shader, _, _)| shader)
    }

    pub(crate) fn compile_native_identified(
        &self,
    ) -> Result<(Arc<CompiledShader>, String, BackendKind), String> {
        let backend =
            if dxil_metal::cache::is_cache_only_mode() || dxil_metal::precompiled::active().is_some() {
                BackendKind::CacheOnly
            } else {
                BackendKind::from_env().unwrap_or(BackendKind::InProcess)
            };
        let rs = RootSignature::new_deferred(
            RootSignatureDesc::from_rts0(&self.snapshot.root_signature).map_err(|e| e.to_string())?,
        );
        let context = |e| format!("compiling strict native candidate: {e}");
        let pipe = ShaderPipeline::with_policy(CacheConfig::from_env(), backend, CompilerPolicy::Native)
            .map_err(context)?;
        let shader = pipe
            .compile_stage(ShaderStage::Compute, &self.snapshot.dxil, Some(&rs), &CompileOptions::default())
            .map_err(context)?;
        if shader.producer != ShaderProducer::NativeDxil {
            return Err(format!("unexpected native candidate producer {:?}", shader.producer));
        }
        Ok((shader, pipe.converter_fingerprint().to_owned(), pipe.backend()))
    }

    /// Check the native requirements against the restored bindings and actual
    /// device pipeline, then read every resource back. Supply a translation of
    /// this capture's DXIL and root signature, e.g. from [Self::compile_native].
    pub fn readback_native(&self, shader: &CompiledShader) -> Result<Vec<Vec<u8>>, String> {
        d3d12_metal::metal::dispatch_snapshot::execute_native(self.snapshot, shader)
    }

    pub fn run_native(&self, shader: &CompiledShader) -> Result<Comparison, String> {
        compare(self.snapshot, &self.readback_native(shader)?)
    }

    /// Optional automatic linear-layout control, respecting the configured
    /// conversion backend (including cache-only misses).
    pub fn compile_linear_msc(&self) -> Result<Arc<CompiledShader>, String> {
        let opts = CompileOptions { ignore_embedded_root_signature: true, ..Default::default() };
        let pipe = ShaderPipeline::global().map_err(|e| format!("compiling linear control: {e}"))?;
        if pipe.policy() != CompilerPolicy::Msc {
            return Err("linear MSC control requires PORT_SHADER_COMPILER=msc".into());
        }
        let shader = pipe
            .compile_stage(ShaderStage::Compute, &self.snapshot.dxil, None, &opts)
            .map_err(|e| format!("compiling linear control: {e}"))?;
        if !CompilerPolicy::Msc.accepts(shader.producer) {
            return Err(format!("unexpected linear control producer {:?}", shader.producer));
        }
        Ok(shader)
    }

    pub fn run_linear(&self, shader: &CompiledShader) -> Result<Comparison, String> {
        let k = Kernel::from_compiled(shader, self.snapshot.kernel.tbuf_masks)?;
        self.run(&k, Layout::Linear(&shader.reflection.resources))
    }

    pub fn linear_msc(&self) -> Result<Comparison, String> {
        let shader = self.compile_linear_msc()?;
        self.run_linear(&shader)
    }
}
