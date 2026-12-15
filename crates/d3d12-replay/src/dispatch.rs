//! Differential replay of one captured direct compute dispatch.
//!
//! For complete snapshots call [Runner::reference] first. For files requiring
//! guarded replay use [Runner::run_native] with the original strict compilation.
//! Each [Runner::run] creates new resources
//! from the same preimages. A completed dispatch with different bytes returns
//! a [Comparison] with [Comparison::passed] false. Invalid captures,
//! unsupported mappings, and Metal errors return Err instead.

pub use d3d12_metal::metal::dispatch_snapshot::{
    binding_plan, wait_for_capture, Binding, BufferTexture, BufferViewKey, Descriptor, Identity, Kernel,
    Layout, Placement, ResourceImage, Slot, Snapshot, Source, ViewDesc, ViewKey,
};
pub use d3d12_metal::types::ResourceDesc;
use dxil_metal::{
    hash::hash128, BackendKind, CompileOptions, CompiledShader, CompilerPolicy, RootSignature,
    RootSignatureDesc, ShaderPipeline, ShaderStage,
};
pub use dxil_metal::{DescriptorRangeType as Class, FunctionConstant, ResourceLocation, ResourceType};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub offset: usize,
    pub expected: u8,
    pub actual: u8,
}

/// Small, bounded summary of a set of byte offsets in one resource.
/// The half-open interval can contain gaps. `runs` counts maximal contiguous
/// ranges, including an isolated byte as one range.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ByteExtent {
    pub start: usize,
    pub end: usize,
    pub runs: usize,
}

impl ByteExtent {
    /// Called once per selected byte, in strictly increasing offset order.
    fn include(extent: &mut Option<Self>, offset: usize) {
        let span = extent.get_or_insert(Self { start: offset, end: offset, runs: 1 });
        debug_assert!(offset >= span.end);
        span.runs += usize::from(offset != span.end);
        span.end = offset + 1;
    }
}

/// Exact differences from the first execution, independent of the saved
/// postimage. Two different executions can have the same mismatch count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadbackDrift {
    pub count: usize,
    pub extent: ByteExtent,
    pub first: Difference,
}

/// Compare packed images without retaining a second copy or a byte mask.
/// The expected byte in the first difference comes from the first execution.
pub fn readback_drift(first: &[u8], current: &[u8]) -> Result<Option<ReadbackDrift>, String> {
    if first.len() != current.len() {
        return Err("readback lengths differ between executions".into());
    }
    if first == current {
        return Ok(None);
    }
    let mut extent = None;
    let mut count = 0;
    for (i, (a, b)) in first.iter().zip(current).enumerate() {
        if a != b {
            ByteExtent::include(&mut extent, i);
            count += 1;
        }
    }
    Ok(extent.map(|extent| {
        let offset = extent.start;
        ReadbackDrift {
            count,
            extent,
            first: Difference { offset, expected: first[offset], actual: current[offset] },
        }
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceComparison {
    pub bytes: usize,
    pub changed_in_capture: usize,
    pub capture_extent: Option<ByteExtent>,
    pub mismatches: usize,
    pub mismatch_extent: Option<ByteExtent>,
    /// Mismatches at offsets where the saved preimage equals the postimage.
    /// Equality at such an offset does not prove absence of a write.
    pub mismatches_at_unchanged_bytes: usize,
    /// Mismatches where the readback still equals the saved input byte.
    pub mismatches_retaining_input: usize,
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
        writeln!(
            f,
            "retained_resources={} retained_bytes={} total_mismatches={}",
            self.resources.len(),
            self.resources.iter().map(|r| r.bytes).sum::<usize>(),
            self.resources.iter().map(|r| r.mismatches).sum::<usize>()
        )?;
        writeln!(f, "{}", if self.passed() { "MATCH" } else { "MISMATCH" })
    }
}

/// The five disjoint equality patterns for input, captured output and readback.
/// These counts describe values. They cannot establish whether a store occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ByteOutcomes {
    pub all_equal: usize,
    pub reproduced_change: usize,
    pub changed_only_in_replay: usize,
    pub retained_input: usize,
    pub all_distinct: usize,
}

impl ResourceComparison {
    pub fn byte_outcomes(&self) -> ByteOutcomes {
        let replay_only = self.mismatches_at_unchanged_bytes;
        let missed = self.mismatches - replay_only;
        ByteOutcomes {
            all_equal: self.bytes - self.changed_in_capture - replay_only,
            reproduced_change: self.changed_in_capture - missed,
            changed_only_in_replay: replay_only,
            retained_input: self.mismatches_retaining_input,
            all_distinct: missed - self.mismatches_retaining_input,
        }
    }
}

// Lengths are checked by Snapshot::validate and compare. No additional
// readback or copy is needed to distinguish a retained input from a third value.
fn compare_bytes(input: &[u8], expected: &[u8], bytes: &[u8]) -> ResourceComparison {
    debug_assert_eq!(input.len(), expected.len());
    debug_assert_eq!(input.len(), bytes.len());
    let mut result = ResourceComparison {
        bytes: bytes.len(),
        changed_in_capture: 0,
        capture_extent: None,
        mismatches: 0,
        mismatch_extent: None,
        mismatches_at_unchanged_bytes: 0,
        mismatches_retaining_input: 0,
        first: None,
        actual_hash: hash128(bytes),
    };
    // Unmodified inputs can dominate a dispatch by hundreds of MiB. Compare
    // both pairs directly: a matching postimage alone can still contain writes.
    if input == expected && bytes == expected {
        return result;
    }
    for (offset, ((&before, &expected), &actual)) in
        input.iter().zip(expected).zip(bytes).enumerate()
    {
        if before != expected {
            result.changed_in_capture += 1;
            ByteExtent::include(&mut result.capture_extent, offset);
        }
        if expected != actual {
            result.mismatches += 1;
            result.mismatches_at_unchanged_bytes += usize::from(before == expected);
            result.mismatches_retaining_input += usize::from(before == actual);
            ByteExtent::include(&mut result.mismatch_extent, offset);
            result.first.get_or_insert(Difference {
                offset,
                expected,
                actual,
            });
        }
    }
    result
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
        resources.push(compare_bytes(&r.before, &r.after, bytes));
    }
    Ok(Comparison { resources })
}

#[cfg(test)]
mod tests {
    use super::{compare_bytes, ByteExtent, ByteOutcomes};

    #[test]
    fn drift_counts_actual_bytes_even_if_both_fail_in_the_same_places() {
        let original = [0; 8];
        let a = [1, 2, 3, 0, 5, 6, 0, 8];
        let b = [3, 2, 4, 0, 3, 7, 0, 9];
        let left = compare_bytes(&original, &original, &a);
        let right = compare_bytes(&original, &original, &b);
        assert_eq!(left.mismatches, right.mismatches);
        assert_eq!(left.mismatch_extent, right.mismatch_extent);
        let d = super::readback_drift(&a, &b).unwrap().unwrap();
        assert_eq!(d.count, 5);
        assert_eq!(d.extent, ByteExtent { start: 0, end: 8, runs: 4 });
        assert_eq!(d.first, super::Difference { offset: 0, expected: 1, actual: 3 });
        assert_eq!(super::readback_drift(&a, &a).unwrap(), None);
        assert_eq!(super::readback_drift(&[], &[]).unwrap(), None);
        assert!(super::readback_drift(&a, &b[..7]).is_err());
        assert!(super::readback_drift(&a[..7], &b).is_err());
    }

    #[test]
    fn partition_replay_bytes_by_all_three_values() {
        let (mut input, mut expected, mut actual) = (Vec::new(), Vec::new(), Vec::new());
        for a in [0, 1, 255] {
            for b in [0, 1, 255] {
                for c in [0, 1, 255] {
                    input.push(a);
                    expected.push(b);
                    actual.push(c);
                    let counts = compare_bytes(&[a], &[b], &[c]).byte_outcomes();
                    assert_eq!(counts.all_equal, usize::from(a == b && b == c));
                    assert_eq!(counts.reproduced_change, usize::from(a != b && b == c));
                    assert_eq!(counts.changed_only_in_replay, usize::from(a == b && b != c));
                    assert_eq!(counts.retained_input, usize::from(a != b && a == c));
                    assert_eq!(counts.all_distinct, usize::from(a != b && a != c && b != c));
                }
            }
        }
        let r = compare_bytes(&input, &expected, &actual);
        assert_eq!(r.mismatches, 18);
        assert_eq!(r.first.as_ref().unwrap().offset, 1);
        assert_eq!(r.changed_in_capture, 18);
        assert_eq!(
            r.byte_outcomes(),
            ByteOutcomes {
                all_equal: 3,
                reproduced_change: 6,
                changed_only_in_replay: 6,
                retained_input: 6,
                all_distinct: 6,
            }
        );
        // The old counters agree for both outputs. Their relation to the
        // input differs even at the same mismatching offsets.
        let retained = compare_bytes(&input, &expected, &input);
        let third: Vec<_> = input
            .iter()
            .zip(&expected)
            .map(|(&a, &b)| {
                if a == b {
                    a
                } else {
                    [0, 1, 255].into_iter().find(|&x| x != a && x != b).unwrap()
                }
            })
            .collect();
        let other = compare_bytes(&input, &expected, &third);
        assert_eq!(retained.mismatch_extent, other.mismatch_extent);
        assert_eq!(retained.mismatches, other.mismatches);
        assert_eq!(retained.byte_outcomes().retained_input, 18);
        assert_eq!(other.byte_outcomes().all_distinct, 18);
    }

    #[test]
    fn extents_count_runs_without_storing_per_byte_ranges() {
        let mut extent = None;
        for (i, (offset, runs)) in [(0, 1), (1, 1), (4, 2), (6, 3), (7, 3)].into_iter().enumerate() {
            ByteExtent::include(&mut extent, offset);
            assert_eq!(extent, Some(ByteExtent { start: 0, end: offset + 1, runs }), "step {i}");
        }
        let mut last = None;
        ByteExtent::include(&mut last, 255);
        assert_eq!(last, Some(ByteExtent { start: 255, end: 256, runs: 1 }));
    }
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
        self.snapshot.compile_native_identified()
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

    fn compile_msc(&self, root: Option<&RootSignature>) -> Result<Arc<CompiledShader>, String> {
        if self.snapshot.requires_guarded_replay() {
            return Err("this snapshot requires guarded native replay".into());
        }
        let layout = if root.is_some() { "root" } else { "linear" };
        let opts = CompileOptions { ignore_embedded_root_signature: true, ..Default::default() };
        let error = |e| format!("compiling {layout} control: {e}");
        let pipe = ShaderPipeline::global().map_err(error)?;
        if pipe.policy() != CompilerPolicy::Msc {
            return Err(format!("{layout} MSC control requires PORT_SHADER_COMPILER=msc"));
        }
        let shader = pipe
            .compile_stage(ShaderStage::Compute, &self.snapshot.dxil, root, &opts)
            .map_err(error)?;
        if !CompilerPolicy::Msc.accepts(shader.producer) {
            return Err(format!("unexpected {layout} control producer {:?}", shader.producer));
        }
        Ok(shader)
    }

    /// Rebuild the captured compute recipe with its original descriptor tables.
    /// Never use the embedded library to satisfy a cache miss.
    pub fn compile_root_msc(&self) -> Result<Arc<CompiledShader>, String> {
        let desc = RootSignatureDesc::from_rts0(&self.snapshot.root_signature)
            .map_err(|e| format!("decoding captured root signature: {e}"))?;
        self.compile_msc(Some(&RootSignature::new_deferred(desc)))
    }

    /// Optional automatic linear-layout control, respecting the configured
    /// conversion backend (including cache-only misses).
    pub fn compile_linear_msc(&self) -> Result<Arc<CompiledShader>, String> {
        self.compile_msc(None)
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
