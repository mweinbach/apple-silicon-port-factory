//! Safe D3D12 buffer I/O (via `crate::d3d12` + `d3d12_metal`, zero `objc2-metal`),
//! DirectML execution plans, graph topological compilation, and dispatch execution.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use d3d12_metal::metal::cmdlist::{
    CommandAllocator as MtlCommandAllocator, CommandList as MtlCommandList,
};
use d3d12_metal::metal::dml_gpu::{self, DmlDataType, DmlFusedActivation, DmlGemmDesc};
use d3d12_metal::metal::queue::{ListType, Queue as MtlQueue};
use d3d12_metal::metal::resource::Resource as MtlResource;
use d3d12_metal::types::{dim, heap_type, HeapProperties, ResourceDesc};

use super::abi::*;
use super::ops::{execute_op, FusedAct, OpSpec, TensorDesc};
use crate::com::{com_call_slot, com_call_slot_raw};
use crate::strings::rd;
use crate::types::{E_INVALIDARG, HRESULT};

// ============================================================================
// Safe D3D12 Buffer Memory Access (via crate::d3d12 + d3d12_metal, zero objc2-metal)
// ============================================================================

struct BufferCopier {
    queue: MtlQueue,
    alloc: MtlCommandAllocator,
    cl: MtlCommandList,
}

impl BufferCopier {
    fn new() -> Option<Self> {
        let queue = MtlQueue::new(ListType::Copy, "DirectML copy")?;
        let alloc = MtlCommandAllocator::new(ListType::Copy)?;
        let cl = MtlCommandList::new(ListType::Copy)?;
        Some(Self { queue, alloc, cl })
    }

    fn alloc_staging(size: u64, is_readback: bool) -> Option<Arc<MtlResource>> {
        let desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: size.max(16),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let hp = HeapProperties {
            Type: if is_readback { heap_type::READBACK } else { heap_type::UPLOAD },
            ..Default::default()
        };
        let r = MtlResource::new_committed_default(&desc, &hp, "directml staging").ok()?;
        let arc = Arc::new(r);
        arc.register_ptr();
        Some(arc)
    }

    fn read_buffer(&mut self, src: &Arc<MtlResource>, offset: u64, len: usize) -> Option<Vec<u8>> {
        let rb = Self::alloc_staging(len as u64, true)?;
        self.alloc.reset();
        self.cl.begin(&self.alloc).ok()?;
        self.cl.barrier();
        self.cl.copy_buffer(&rb, 0, src, offset, len as u64).ok()?;
        self.cl.barrier();
        self.cl.close().ok()?;
        let v = self.queue.submit_immediate_list(&mut self.cl);
        self.queue.timeline.wait_cpu(v, u64::MAX);
        let p = rb.cpu_ptr()?;
        let mut out = vec![0u8; len];
        unsafe { std::ptr::copy_nonoverlapping(p, out.as_mut_ptr(), len) };
        Some(out)
    }

    fn write_buffer(&mut self, dst: &Arc<MtlResource>, offset: u64, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let Some(up) = Self::alloc_staging(data.len() as u64, false) else {
            return false;
        };
        let Some(p) = up.cpu_ptr() else {
            return false;
        };
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len()) };
        self.alloc.reset();
        if self.cl.begin(&self.alloc).is_err() {
            return false;
        }
        self.cl.barrier();
        if self.cl.copy_buffer(dst, offset, &up, 0, data.len() as u64).is_err() {
            let _ = self.cl.close();
            return false;
        }
        self.cl.barrier();
        if self.cl.close().is_err() {
            return false;
        }
        let v = self.queue.submit_immediate_list(&mut self.cl);
        self.queue.timeline.wait_cpu(v, u64::MAX);
        true
    }
}

fn copier_lock() -> &'static Mutex<Option<BufferCopier>> {
    static C: OnceLock<Mutex<Option<BufferCopier>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

#[derive(Clone, Debug)]
pub(super) struct BufferBinding {
    pub(super) resource_ptr: usize,
    pub(super) offset: u64,
    pub(super) size: u64,
}

#[derive(Clone, Debug)]
pub(super) enum BindingSlot {
    None,
    Buffer(BufferBinding),
    BufferArray(Vec<BufferBinding>),
}

impl BindingSlot {
    pub(super) fn first_buffer(&self) -> Option<&BufferBinding> {
        match self {
            BindingSlot::None => None,
            BindingSlot::Buffer(b) => Some(b),
            BindingSlot::BufferArray(v) => v.first(),
        }
    }
}

pub(super) struct BindingTableState {
    pub(super) target_ptr: usize,
    pub(super) cpu_handle: usize,
    pub(super) gpu_handle: u64,
    pub(super) size_in_descriptors: u32,
    pub(super) inputs: Vec<BindingSlot>,
    pub(super) outputs: Vec<BindingSlot>,
    pub(super) temp: BindingSlot,
    pub(super) persistent: BindingSlot,
}

/// Read `len` bytes from a D3D12 buffer binding (fast-path on `cpu_ptr` / `shared_slice`,
/// GPU staging readback fallback via `BufferCopier`, or foreign COM `Map`/`Unmap`).
pub(super) unsafe fn read_d3d12_buffer(binding: &BufferBinding, min_len: usize) -> Option<Vec<u8>> {
    if binding.resource_ptr == 0 {
        return None;
    }
    let len = (binding.size as usize).max(min_len);
    if len == 0 {
        return Some(Vec::new());
    }
    if let Some(res) = crate::d3d12::resource::from_ptr(binding.resource_ptr as *mut c_void) {
        let width = res.r.desc.Width;
        if binding.offset >= width {
            return Some(vec![0u8; len]);
        }
        let avail = (width - binding.offset).min(len as u64) as usize;
        if let Some(p) = res.r.cpu_ptr() {
            let mut out = vec![0u8; len];
            std::ptr::copy_nonoverlapping(p.add(binding.offset as usize), out.as_mut_ptr(), avail);
            return Some(out);
        }
        if let Some(s) = res.r.shared_slice(binding.offset, avail) {
            let mut out = vec![0u8; len];
            out[..s.len()].copy_from_slice(s);
            return Some(out);
        }
        let mut cg = copier_lock().lock().unwrap();
        if cg.is_none() {
            *cg = BufferCopier::new();
        }
        if let Some(copier) = cg.as_mut() {
            if let Some(mut v) = copier.read_buffer(&res.r, binding.offset, avail) {
                v.resize(len, 0);
                return Some(v);
            }
        }
        return None;
    }
    // Foreign ID3D12Resource COM fallback (Map slot 8, Unmap slot 9)
    let p_res = binding.resource_ptr as *mut c_void;
    let mut mapped: *mut c_void = std::ptr::null_mut();
    if com_call_slot(p_res, 8, 0, 0, (&mut mapped as *mut *mut c_void) as u64) < 0
        || mapped.is_null()
    {
        return None;
    }
    let mut out = vec![0u8; len];
    std::ptr::copy_nonoverlapping(
        (mapped as *const u8).add(binding.offset as usize),
        out.as_mut_ptr(),
        len,
    );
    let _ = com_call_slot_raw(p_res, 9, &[0, 0]);
    Some(out)
}

/// Write `data` into a D3D12 buffer binding (`cpu_ptr` direct write, GPU upload via
/// `BufferCopier` for DEFAULT heaps, or foreign COM `Map`/`Unmap`).
pub(super) unsafe fn write_d3d12_buffer(binding: &BufferBinding, data: &[u8]) {
    if binding.resource_ptr == 0 || data.is_empty() {
        return;
    }
    let max_write = if binding.size > 0 {
        data.len().min(binding.size as usize)
    } else {
        data.len()
    };
    let slice = &data[..max_write];
    if let Some(res) = crate::d3d12::resource::from_ptr(binding.resource_ptr as *mut c_void) {
        let width = res.r.desc.Width;
        if binding.offset >= width {
            return;
        }
        let clamped = slice.len().min((width - binding.offset) as usize);
        if let Some(p) = res.r.cpu_ptr() {
            std::ptr::copy_nonoverlapping(slice.as_ptr(), p.add(binding.offset as usize), clamped);
            return;
        }
        let mut cg = copier_lock().lock().unwrap();
        if cg.is_none() {
            *cg = BufferCopier::new();
        }
        if let Some(copier) = cg.as_mut() {
            let _ = copier.write_buffer(&res.r, binding.offset, &slice[..clamped]);
        }
        return;
    }
    let p_res = binding.resource_ptr as *mut c_void;
    let mut mapped: *mut c_void = std::ptr::null_mut();
    if com_call_slot(p_res, 8, 0, 0, (&mut mapped as *mut *mut c_void) as u64) >= 0
        && !mapped.is_null()
    {
        std::ptr::copy_nonoverlapping(
            slice.as_ptr(),
            (mapped as *mut u8).add(binding.offset as usize),
            slice.len(),
        );
        let _ = com_call_slot_raw(p_res, 9, &[0, 0]);
    }
}

// ============================================================================
// Graph Execution Plan (for IDMLDevice1::CompileGraph)
// ============================================================================

#[derive(Clone)]
pub(super) struct GraphPlan {
    pub(super) input_count: usize,
    pub(super) output_count: usize,
    pub(super) nodes: Vec<OpSpec>,
    pub(super) order: Vec<usize>,
    /// `(graph_input_idx, to_node, to_node_input)`
    pub(super) input_edges: Vec<(usize, usize, usize)>,
    /// `(from_node, from_node_output, graph_output_idx)`
    pub(super) output_edges: Vec<(usize, usize, usize)>,
    /// `(from_node, from_node_output, to_node, to_node_input)`
    pub(super) inter_edges: Vec<(usize, usize, usize, usize)>,
}

#[derive(Clone)]
pub(super) enum ExecutionPlan {
    Single(OpSpec),
    Graph(GraphPlan),
}

pub(super) struct CompiledOpState {
    pub(super) plan: ExecutionPlan,
    pub(super) binding_props: DML_BINDING_PROPERTIES,
    /// Persistent-resource byte spans for `OWNED_BY_DML` inputs (single-op path).
    pub(super) persistent_inputs: Vec<(usize, u64, u64)>,
}

/// Parse and topologically sort a `DML_GRAPH_DESC`, returning the compiled
/// [`GraphPlan`] and required descriptor count.
pub(super) unsafe fn parse_graph_plan(
    desc_ptr: *const DML_GRAPH_DESC,
    resolve_op: impl Fn(*mut c_void) -> Option<OpSpec>,
) -> Result<(GraphPlan, u32), HRESULT> {
    if desc_ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let gd = rd(desc_ptr);
    if gd.NodeCount == 0 || gd.Nodes.is_null() {
        return Err(E_INVALIDARG);
    }
    let n_nodes = gd.NodeCount as usize;
    let mut nodes = Vec::with_capacity(n_nodes);
    for i in 0..n_nodes {
        let nd = rd(gd.Nodes.add(i));
        if nd.Type != DML_GRAPH_NODE_TYPE_OPERATOR || nd.Desc.is_null() {
            return Err(E_INVALIDARG);
        }
        let ond = rd(nd.Desc as *const DML_OPERATOR_GRAPH_NODE_DESC);
        let Some(op_spec) = resolve_op(ond.Operator) else {
            return Err(E_INVALIDARG);
        };
        nodes.push(op_spec);
    }

    let mut input_edges = Vec::with_capacity(gd.InputEdgeCount as usize);
    if gd.InputEdgeCount > 0 {
        if gd.InputEdges.is_null() {
            return Err(E_INVALIDARG);
        }
        for i in 0..gd.InputEdgeCount as usize {
            let e = rd(gd.InputEdges.add(i));
            if e.Type != DML_GRAPH_EDGE_TYPE_INPUT || e.Desc.is_null() {
                return Err(E_INVALIDARG);
            }
            let ie = rd(e.Desc as *const DML_INPUT_GRAPH_EDGE_DESC);
            if ie.GraphInputIndex >= gd.InputCount || ie.ToNodeIndex >= gd.NodeCount {
                return Err(E_INVALIDARG);
            }
            input_edges.push((
                ie.GraphInputIndex as usize,
                ie.ToNodeIndex as usize,
                ie.ToNodeInputIndex as usize,
            ));
        }
    }

    let mut output_edges = Vec::with_capacity(gd.OutputEdgeCount as usize);
    if gd.OutputEdgeCount > 0 {
        if gd.OutputEdges.is_null() {
            return Err(E_INVALIDARG);
        }
        for i in 0..gd.OutputEdgeCount as usize {
            let e = rd(gd.OutputEdges.add(i));
            if e.Type != DML_GRAPH_EDGE_TYPE_OUTPUT || e.Desc.is_null() {
                return Err(E_INVALIDARG);
            }
            let oe = rd(e.Desc as *const DML_OUTPUT_GRAPH_EDGE_DESC);
            if oe.FromNodeIndex >= gd.NodeCount || oe.GraphOutputIndex >= gd.OutputCount {
                return Err(E_INVALIDARG);
            }
            output_edges.push((
                oe.FromNodeIndex as usize,
                oe.FromNodeOutputIndex as usize,
                oe.GraphOutputIndex as usize,
            ));
        }
    }

    let mut inter_edges = Vec::with_capacity(gd.IntermediateEdgeCount as usize);
    let mut in_deg = vec![0usize; n_nodes];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n_nodes];
    if gd.IntermediateEdgeCount > 0 {
        if gd.IntermediateEdges.is_null() {
            return Err(E_INVALIDARG);
        }
        for i in 0..gd.IntermediateEdgeCount as usize {
            let e = rd(gd.IntermediateEdges.add(i));
            if e.Type != DML_GRAPH_EDGE_TYPE_INTERMEDIATE || e.Desc.is_null() {
                return Err(E_INVALIDARG);
            }
            let me = rd(e.Desc as *const DML_INTERMEDIATE_GRAPH_EDGE_DESC);
            if me.FromNodeIndex >= gd.NodeCount || me.ToNodeIndex >= gd.NodeCount {
                return Err(E_INVALIDARG);
            }
            let u = me.FromNodeIndex as usize;
            let v = me.ToNodeIndex as usize;
            inter_edges.push((
                u,
                me.FromNodeOutputIndex as usize,
                v,
                me.ToNodeInputIndex as usize,
            ));
            adj[u].push(v);
            in_deg[v] += 1;
        }
    }

    // Kahn's topological sort
    let mut queue: VecDeque<usize> = (0..n_nodes).filter(|&i| in_deg[i] == 0).collect();
    let mut order = Vec::with_capacity(n_nodes);
    while let Some(u) = queue.pop_front() {
        order.push(u);
        for &v in &adj[u] {
            in_deg[v] -= 1;
            if in_deg[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    if order.len() != n_nodes {
        return Err(E_INVALIDARG); // Cycle detected
    }

    let req_descs = (gd.InputCount + gd.OutputCount).max(1);
    Ok((
        GraphPlan {
            input_count: gd.InputCount as usize,
            output_count: gd.OutputCount as usize,
            nodes,
            order,
            input_edges,
            output_edges,
            inter_edges,
        },
        req_descs,
    ))
}

/// Execute `IDMLOperatorInitializer` initialization: copy any `DML_TENSOR_FLAG_OWNED_BY_DML`
/// input tensors from the initializer's bound inputs into each operator's persistent output buffer.
pub(super) unsafe fn run_initialize(ops: &[Arc<CompiledOpState>], bt: &BindingTableState) {
    crate::d3d12::cs::flush();
    for (op_idx, compiled) in ops.iter().enumerate() {
        if compiled.persistent_inputs.is_empty() {
            continue;
        }
        let Some(persist_dst) = bt.outputs.get(op_idx).and_then(|s| s.first_buffer()) else {
            continue;
        };
        let input_bindings: Vec<Option<&BufferBinding>> = match bt.inputs.get(op_idx) {
            Some(BindingSlot::BufferArray(arr)) => arr.iter().map(Some).collect(),
            Some(BindingSlot::Buffer(b)) => vec![Some(b)],
            _ => continue,
        };
        for &(in_slot, dst_rel_off, byte_len) in &compiled.persistent_inputs {
            if let Some(Some(src_b)) = input_bindings.get(in_slot) {
                if let Some(bytes) = read_d3d12_buffer(src_b, byte_len as usize) {
                    let sub_dst = BufferBinding {
                        resource_ptr: persist_dst.resource_ptr,
                        offset: persist_dst.offset.saturating_add(dst_rel_off),
                        size: byte_len,
                    };
                    write_d3d12_buffer(&sub_dst, &bytes[..byte_len as usize]);
                }
            }
        }
    }
}

fn map_fused_act(act: Option<FusedAct>) -> Option<DmlFusedActivation> {
    Some(match act {
        None => DmlFusedActivation::None,
        Some(FusedAct::Identity) => DmlFusedActivation::Identity,
        Some(FusedAct::Relu) => DmlFusedActivation::Relu,
        Some(FusedAct::Sigmoid) => DmlFusedActivation::Sigmoid,
        Some(FusedAct::Tanh) => DmlFusedActivation::Tanh,
        Some(FusedAct::LeakyRelu(a)) => DmlFusedActivation::LeakyRelu(a),
        Some(FusedAct::Elu(a)) => DmlFusedActivation::Elu(a),
        Some(FusedAct::Linear(a, b)) => DmlFusedActivation::Linear(a, b),
        Some(FusedAct::HardSigmoid(a, b)) => DmlFusedActivation::HardSigmoid(a, b),
        Some(FusedAct::ScaledElu(a, g)) => DmlFusedActivation::ScaledElu(a, g),
        Some(FusedAct::ScaledTanh(a, b)) => DmlFusedActivation::ScaledTanh(a, b),
        Some(FusedAct::Softplus(s)) => DmlFusedActivation::Softplus(s),
        Some(FusedAct::Softsign) => DmlFusedActivation::Softsign,
        Some(FusedAct::ThresholdedRelu(a)) => DmlFusedActivation::ThresholdedRelu(a),
        Some(FusedAct::Gelu) => DmlFusedActivation::Gelu,
        Some(FusedAct::Celu(a)) => DmlFusedActivation::Celu(a),
        Some(FusedAct::Clip(lo, hi)) => DmlFusedActivation::Clip(lo as f32, hi as f32),
        Some(
            FusedAct::ParametricSoftplus(_, _)
            | FusedAct::Shrink(_, _)
            | FusedAct::Swish(_)
            | FusedAct::HardSwish(_, _),
        ) => return None,
    })
}

/// Computes a single flat batch stride (in elements) when `td`'s leading batch dimensions
/// right-align cleanly against `out_batch_dims` (either all-broadcast -> 0, or contiguous
/// linear multiples). Returns `None` for non-linear multi-axis broadcast patterns.
fn uniform_batch_stride(td: &TensorDesc, out_batch_dims: &[u32]) -> Option<u64> {
    let ob = out_batch_dims.len();
    if ob == 0 {
        return Some(0);
    }
    let tb = td.sizes.len().saturating_sub(2);
    let mut base: Option<u64> = None;
    let mut weight = 1u64;
    for rev_i in 0..ob {
        let od = ob - 1 - rev_i;
        let out_sz = out_batch_dims[od];
        if out_sz <= 1 {
            continue;
        }
        let (td_sz, td_st) = if rev_i < tb {
            let td_d = tb - 1 - rev_i;
            (td.sizes[td_d], td.strides[td_d] as u64)
        } else {
            (1u32, 0u64)
        };
        let eff = if td_sz == 1 {
            0u64
        } else if td_sz == out_sz {
            td_st
        } else {
            return None;
        };
        match base {
            None => base = Some(eff),
            Some(b) => {
                if eff != b.checked_mul(weight)? {
                    return None;
                }
            }
        }
        weight = weight.checked_mul(out_sz as u64)?;
    }
    Some(base.unwrap_or(0))
}

fn ranges_overlap(a_start: u64, a_len: u64, b_start: u64, b_len: u64) -> bool {
    let a_end = a_start.saturating_add(a_len);
    let b_end = b_start.saturating_add(b_len);
    a_start < b_end && b_start < a_end
}

/// Optional Metal 4.1 MPP GPU path for `OpSpec::Gemm` (`PORT_METAL41_DIRECTML_GPU=1` /
/// `PORT_METAL41=1`). Returns `true` when executed directly on GPU without CPU staging.
unsafe fn try_run_gemm_gpu(
    compiled: &CompiledOpState,
    spec: &OpSpec,
    flat_inputs: &[Option<BufferBinding>],
    persist_buf: Option<&BufferBinding>,
    bt: &BindingTableState,
) -> bool {
    if !d3d12_metal::metal::m41::directml_gpu_enabled() || !matches!(spec, OpSpec::Gemm { .. }) {
        return false;
    }
    let resolve_input = |slot: usize| -> Option<BufferBinding> {
        if let Some(Some(bb)) = flat_inputs.get(slot) {
            if bb.resource_ptr != 0 {
                return Some(bb.clone());
            }
        }
        if let Some(&(_, p_off, p_len)) = compiled.persistent_inputs.iter().find(|&&(idx, _, _)| idx == slot) {
            if let Some(pb) = persist_buf {
                return Some(BufferBinding {
                    resource_ptr: pb.resource_ptr,
                    offset: pb.offset.saturating_add(p_off),
                    size: p_len,
                });
            }
        }
        None
    };
    let Some(out_bb) = bt.outputs.first().and_then(|s| s.first_buffer()) else {
        return false;
    };
    let a_bb = resolve_input(0);
    let b_bb = resolve_input(1);
    let c_bb = resolve_input(2);
    try_run_gemm_gpu_bindings(spec, [a_bb.as_ref(), b_bb.as_ref(), c_bb.as_ref()], out_bb)
}

/// Core Metal 4.1 MPP GPU GEMM dispatcher shared by single-op and graph execution.
unsafe fn try_run_gemm_gpu_bindings(
    spec: &OpSpec,
    in_bbs: [Option<&BufferBinding>; 3],
    out_bb: &BufferBinding,
) -> bool {
    if !d3d12_metal::metal::m41::directml_gpu_enabled() {
        return false;
    }
    let OpSpec::Gemm { a, b, c, output, trans_a, trans_b, alpha, beta, fused } = spec else {
        return false;
    };
    let (dtype, elem_bytes) = match output.data_type {
        DML_TENSOR_DATA_TYPE_FLOAT32 => (DmlDataType::Float32, 4u64),
        DML_TENSOR_DATA_TYPE_FLOAT16 => (DmlDataType::Float16, 2u64),
        _ => return false,
    };
    if a.data_type != output.data_type || b.data_type != output.data_type {
        return false;
    }
    let (out_rank, a_rank, b_rank) = (output.sizes.len(), a.sizes.len(), b.sizes.len());
    if out_rank < 2 || a_rank < 2 || b_rank < 2 {
        return false;
    }
    let m = output.sizes[out_rank - 2];
    let n = output.sizes[out_rank - 1];
    let a_rows = a.sizes[a_rank - 2];
    let a_cols = a.sizes[a_rank - 1];
    let b_rows = b.sizes[b_rank - 2];
    let b_cols = b.sizes[b_rank - 1];
    let k = if *trans_a { a_rows } else { a_cols };
    if *trans_a {
        if a_rows != k || a_cols != m {
            return false;
        }
    } else if a_rows != m || a_cols != k {
        return false;
    }
    if *trans_b {
        if b_rows != n || b_cols != k {
            return false;
        }
    } else if b_rows != k || b_cols != n {
        return false;
    }
    // Require packed row-major inner 2D strides for A, B, and Output (`tensor_inline`).
    let packed_2d = |td: &TensorDesc, rows: u32, cols: u32| -> bool {
        let r = td.sizes.len();
        (cols <= 1 || td.strides[r - 1] == 1) && (rows <= 1 || td.strides[r - 2] == cols)
    };
    if !packed_2d(a, a_rows, a_cols) || !packed_2d(b, b_rows, b_cols) || !packed_2d(output, m, n) {
        return false;
    }

    let batch_dims = &output.sizes[..out_rank - 2];
    let batches_u64 = batch_dims.iter().fold(1u64, |acc, &v| acc.saturating_mul(v as u64));
    let Ok(batches) = u32::try_from(batches_u64) else {
        return false;
    };
    if batches == 0 || m == 0 || n == 0 || k == 0 {
        return false;
    }
    let (Some(a_batch_stride), Some(b_batch_stride), Some(out_batch_stride)) = (
        uniform_batch_stride(a, batch_dims),
        uniform_batch_stride(b, batch_dims),
        uniform_batch_stride(output, batch_dims),
    ) else {
        return false;
    };

    let (Some(a_bb), Some(b_bb)) = (in_bbs[0], in_bbs[1]) else {
        return false;
    };
    let resolve_res = |bb: &BufferBinding, td: &TensorDesc| -> Option<(Arc<MtlResource>, u64)> {
        if bb.resource_ptr == 0 {
            return None;
        }
        let res = crate::d3d12::resource::from_ptr(bb.resource_ptr as *mut c_void)?;
        if res.r.gpu_va == 0 {
            return None;
        }
        let va = res.r.gpu_va.checked_add(bb.offset)?;
        if va % elem_bytes != 0 {
            return None;
        }
        if bb.offset.checked_add(td.total_bytes)? > res.r.desc.Width {
            return None;
        }
        Some((res.r.clone(), bb.offset))
    };

    let (Some((a_res, a_off)), Some((b_res, b_off)), Some((out_res, out_off))) = (
        resolve_res(a_bb, a),
        resolve_res(b_bb, b),
        resolve_res(out_bb, output),
    ) else {
        return false;
    };

    let mut has_c = false;
    let mut c_res_pair: Option<(Arc<MtlResource>, u64)> = None;
    let (mut c_batch_stride, mut c_row_stride, mut c_col_stride) = (0u64, 0u64, 0u64);
    if let Some(cd) = c.as_ref() {
        if *beta != 0.0 {
            if cd.data_type != output.data_type || cd.sizes.is_empty() {
                return false;
            }
            let Some(c_bb) = in_bbs[2] else {
                return false;
            };
            let Some(c_pair) = resolve_res(c_bb, cd) else {
                return false;
            };
            let cr = cd.sizes.len();
            c_col_stride = if cd.sizes[cr - 1] == 1 {
                0
            } else if cd.sizes[cr - 1] == n {
                cd.strides[cr - 1] as u64
            } else {
                return false;
            };
            c_row_stride = if cr < 2 || cd.sizes[cr - 2] == 1 {
                0
            } else if cd.sizes[cr - 2] == m {
                cd.strides[cr - 2] as u64
            } else {
                return false;
            };
            let Some(cbs) = uniform_batch_stride(cd, batch_dims) else {
                return false;
            };
            c_batch_stride = cbs;
            c_res_pair = Some(c_pair);
            has_c = true;
        }
    }

    // Refuse aliased output vs inputs so parallel threadgroups never race.
    let out_va = out_res.gpu_va + out_off;
    if ranges_overlap(out_va, output.total_bytes, a_res.gpu_va + a_off, a.total_bytes)
        || ranges_overlap(out_va, output.total_bytes, b_res.gpu_va + b_off, b.total_bytes)
    {
        return false;
    }
    if let (Some((cr, coff)), Some(cd)) = (&c_res_pair, c.as_ref()) {
        if ranges_overlap(out_va, output.total_bytes, cr.gpu_va + *coff, cd.total_bytes) {
            return false;
        }
    }

    let Some(activation) = map_fused_act(*fused) else {
        return false;
    };
    let desc = DmlGemmDesc {
        dtype,
        batches,
        m,
        n,
        k,
        trans_a: *trans_a,
        trans_b: *trans_b,
        alpha: *alpha,
        beta: *beta,
        a_batch_stride_elems: a_batch_stride,
        b_batch_stride_elems: b_batch_stride,
        out_batch_stride_elems: out_batch_stride,
        c_batch_stride_elems: c_batch_stride,
        c_row_stride_elems: c_row_stride,
        c_col_stride_elems: c_col_stride,
        has_c,
        activation,
    };
    let c_arg = c_res_pair.as_ref().map(|(r, off)| (&**r, *off));
    match dml_gpu::try_execute_gemm((&*a_res, a_off), (&*b_res, b_off), c_arg, (&*out_res, out_off), &desc) {
        Ok(true) => true,
        Ok(false) => false,
        Err(e) => {
            log::warn!(target: "d3d", "directml: Metal 4.1 MPP GPU GEMM fallback to CPU: {e}");
            false
        }
    }
}

/// Execute one compiled single operator against D3D12 buffer bindings.
pub(super) unsafe fn run_single_op(
    compiled: &CompiledOpState,
    spec: &OpSpec,
    bt: &BindingTableState,
) {
    crate::d3d12::cs::flush();
    let in_descs = spec.input_descs();
    let out_descs = spec.output_descs();
    let persist_buf = bt.persistent.first_buffer();

    // Flatten bindings: allow separate Buffer slots OR BufferArray entries (e.g. Join, Quantize).
    let flatten_slots = |slots: &[BindingSlot]| -> Vec<Option<BufferBinding>> {
        let mut flat = Vec::with_capacity(slots.len());
        for s in slots {
            match s {
                BindingSlot::None => flat.push(None),
                BindingSlot::Buffer(b) => flat.push(Some(b.clone())),
                BindingSlot::BufferArray(arr) => {
                    for b in arr {
                        flat.push(Some(b.clone()));
                    }
                }
            }
        }
        flat
    };
    let flat_inputs = flatten_slots(&bt.inputs);

    if try_run_gemm_gpu(compiled, spec, &flat_inputs, persist_buf, bt) {
        return;
    }

    let mut owned_inputs: Vec<Option<Vec<u8>>> = Vec::with_capacity(in_descs.len());
    for (i, td_opt) in in_descs.iter().enumerate() {
        let Some(td) = td_opt else {
            owned_inputs.push(None);
            continue;
        };
        if let Some(Some(bb)) = flat_inputs.get(i) {
            if bb.resource_ptr != 0 {
                owned_inputs.push(read_d3d12_buffer(bb, td.total_bytes as usize));
                continue;
            }
        }
        // Fallback for OWNED_BY_DML tensor stored in persistent buffer during Initialize.
        if let Some(&(_, p_off, p_len)) = compiled.persistent_inputs.iter().find(|&&(idx, _, _)| idx == i) {
            if let Some(pb) = persist_buf {
                let sub = BufferBinding {
                    resource_ptr: pb.resource_ptr,
                    offset: pb.offset.saturating_add(p_off),
                    size: p_len,
                };
                owned_inputs.push(read_d3d12_buffer(&sub, td.total_bytes as usize));
                continue;
            }
        }
        owned_inputs.push(None);
    }

    let mut owned_outputs: Vec<Option<Vec<u8>>> = out_descs
        .iter()
        .map(|td_opt| td_opt.map(|td| vec![0u8; td.total_bytes as usize]))
        .collect();

    {
        let in_slices: Vec<Option<&[u8]>> = owned_inputs.iter().map(|v| v.as_deref()).collect();
        let mut out_slices: Vec<Option<&mut [u8]>> =
            owned_outputs.iter_mut().map(|v| v.as_deref_mut()).collect();
        execute_op(spec, &in_slices, &mut out_slices);
    }

    let flat_outputs = flatten_slots(&bt.outputs);

    for (i, out_data) in owned_outputs.into_iter().enumerate() {
        if let (Some(bytes), Some(Some(bb))) = (out_data, flat_outputs.get(i)) {
            write_d3d12_buffer(bb, &bytes);
        }
    }
}

/// Execute a compiled multi-node DirectML graph in topological order.
/// Graph inputs are read lazily so `OpSpec::Gemm` nodes executed directly on GPU
/// (when their inputs/output are GPU-backed graph buffers) avoid CPU staging.
pub(super) unsafe fn run_graph(graph: &GraphPlan, bt: &BindingTableState) {
    crate::d3d12::cs::flush();
    let gpu_gemm_on = d3d12_metal::metal::m41::directml_gpu_enabled();
    let mut graph_in_min_len: Vec<usize> = vec![0; graph.input_count];
    for &(g_in, to_node, to_slot) in &graph.input_edges {
        if g_in < graph.input_count {
            let min_len = graph
                .nodes
                .get(to_node)
                .and_then(|n| n.input_descs().get(to_slot).copied().flatten())
                .map_or(0, |t| t.total_bytes as usize);
            graph_in_min_len[g_in] = graph_in_min_len[g_in].max(min_len);
        }
    }
    let mut graph_in_bufs: Vec<Option<Vec<u8>>> = vec![None; graph.input_count];
    let mut graph_in_loaded: Vec<bool> = vec![false; graph.input_count];

    let mut node_outputs: Vec<Vec<Option<Vec<u8>>>> = graph
        .nodes
        .iter()
        .map(|n| vec![None; n.output_descs().len()])
        .collect();

    for &node_idx in &graph.order {
        let spec = &graph.nodes[node_idx];

        // Dispatch GPU-backed `OpSpec::Gemm` nodes whose inputs are graph inputs and
        // whose sole consumer is a single graph output (no intermediate edges).
        if gpu_gemm_on && matches!(spec, OpSpec::Gemm { .. }) {
            let has_inter_in = graph.inter_edges.iter().any(|&(_, _, tn, _)| tn == node_idx);
            let has_inter_out = graph.inter_edges.iter().any(|&(fn_, fs, _, _)| fn_ == node_idx && fs == 0);
            if !has_inter_in && !has_inter_out {
                let mut out_edges = graph
                    .output_edges
                    .iter()
                    .filter(|&&(fn_, fs, _)| fn_ == node_idx && fs == 0);
                if let (Some(&(_, _, g_out)), None) = (out_edges.next(), out_edges.next()) {
                    if let Some(out_bb) = bt.outputs.get(g_out).and_then(|s| s.first_buffer()) {
                        let mut in_bbs: [Option<&BufferBinding>; 3] = [None, None, None];
                        let mut used_g_in: [Option<usize>; 3] = [None, None, None];
                        for &(g_in, to_n, to_slot) in &graph.input_edges {
                            if to_n == node_idx && to_slot < 3 {
                                in_bbs[to_slot] = bt.inputs.get(g_in).and_then(|s| s.first_buffer());
                                used_g_in[to_slot] = Some(g_in);
                            }
                        }
                        // Refuse GPU write if `out_bb` aliases an unrelated graph input in a
                        // multi-node graph so later nodes never observe a clobbered input.
                        let mut alias_conflict = false;
                        if graph.nodes.len() > 1 && out_bb.resource_ptr != 0 {
                            if let Some(out_res) =
                                crate::d3d12::resource::from_ptr(out_bb.resource_ptr as *mut c_void)
                            {
                                let out_len = spec
                                    .output_descs()
                                    .first()
                                    .copied()
                                    .flatten()
                                    .map_or(out_bb.size, |t| t.total_bytes);
                                let out_va = out_res.r.gpu_va.saturating_add(out_bb.offset);
                                for (gi, &min_len) in graph_in_min_len.iter().enumerate() {
                                    if used_g_in.contains(&Some(gi)) {
                                        continue;
                                    }
                                    if let Some(ibb) = bt.inputs.get(gi).and_then(|s| s.first_buffer()) {
                                        if ibb.resource_ptr != 0 {
                                            if let Some(ir) = crate::d3d12::resource::from_ptr(
                                                ibb.resource_ptr as *mut c_void,
                                            ) {
                                                let ilen = ibb.size.max(min_len as u64);
                                                let iva = ir.r.gpu_va.saturating_add(ibb.offset);
                                                if out_res.r.gpu_va != 0
                                                    && ir.r.gpu_va != 0
                                                    && ranges_overlap(out_va, out_len, iva, ilen)
                                                {
                                                    alias_conflict = true;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if !alias_conflict && try_run_gemm_gpu_bindings(spec, in_bbs, out_bb) {
                            continue;
                        }
                    }
                }
            }
        }

        let in_descs = spec.input_descs();
        let out_descs = spec.output_descs();

        for &(g_in, to_n, _) in &graph.input_edges {
            if to_n == node_idx && g_in < graph.input_count && !graph_in_loaded[g_in] {
                graph_in_loaded[g_in] = true;
                if let Some(bb) = bt.inputs.get(g_in).and_then(|s| s.first_buffer()) {
                    graph_in_bufs[g_in] = read_d3d12_buffer(bb, graph_in_min_len[g_in]);
                }
            }
        }

        let mut in_slices: Vec<Option<&[u8]>> = vec![None; in_descs.len()];
        for &(g_in, to_n, to_slot) in &graph.input_edges {
            if to_n == node_idx && to_slot < in_slices.len() {
                in_slices[to_slot] = graph_in_bufs.get(g_in).and_then(|v| v.as_deref());
            }
        }
        for &(from_n, from_slot, to_n, to_slot) in &graph.inter_edges {
            if to_n == node_idx && to_slot < in_slices.len() {
                in_slices[to_slot] = node_outputs
                    .get(from_n)
                    .and_then(|outs| outs.get(from_slot))
                    .and_then(|v| v.as_deref());
            }
        }

        let mut cur_outs: Vec<Option<Vec<u8>>> = out_descs
            .iter()
            .map(|td_opt| td_opt.map(|td| vec![0u8; td.total_bytes as usize]))
            .collect();
        {
            let mut out_slices: Vec<Option<&mut [u8]>> =
                cur_outs.iter_mut().map(|v| v.as_deref_mut()).collect();
            execute_op(spec, &in_slices, &mut out_slices);
        }
        node_outputs[node_idx] = cur_outs;
    }

    for &(from_n, from_slot, g_out) in &graph.output_edges {
        if g_out >= graph.output_count {
            continue;
        }
        if let (Some(bytes), Some(bb)) = (
            node_outputs
                .get(from_n)
                .and_then(|outs| outs.get(from_slot))
                .and_then(|v| v.as_ref()),
            bt.outputs.get(g_out).and_then(|s| s.first_buffer()),
        ) {
            write_d3d12_buffer(bb, bytes);
        }
    }
}
