//! AMD64 wuceffects 17763.9020, ICompiledEffect vtable RVA 0x21ba8.
//! EffectGenerator::Compile (0x7e74) tests each subgraph at 0x8004.
//! The external branch sets flag 1 and copies the input binding, skipping
//! shader generation and linking altogether (0x8012..0x80ad).
use super::*;
use crate::heap::ProcessView;
use crate::kernel32::guest::OutputBatch;

struct Compiled {
    inputs: Vec<SubgraphInput>,
    stats: ProcessView,
}

static LIVE: LazyLock<PrivateComTable<Compiled>> = LazyLock::new(|| PrivateComTable::new(1024));

fn overlaps_header(addr: usize, len: usize) -> bool {
    fn overlaps<T>(map: &Mutex<HashMap<usize, T>>, addr: usize, len: usize) -> bool {
        map.lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|&base| addr < base + size_of::<GuestComStub>() && base < addr.saturating_add(len))
    }
    LIVE.overlaps_any(addr, len)
        || overlaps(&LIVE_EFFECT_DESCRIPTIONS, addr, len)
        || overlaps(&LIVE_SERIALIZED_BUFFERS, addr, len)
        || overlaps(&LIVE_WRAPPED_STRINGS, addr, len)
}

pub(super) unsafe fn publish_field(addr: usize, bytes: &[u8]) -> bool {
    !overlaps_header(addr, bytes.len())
        && OutputBatch::capture([(addr, bytes.len())]).is_some_and(|out| out.publish([bytes]))
}

pub(super) unsafe fn capture_output(ptr: *mut *mut c_void) -> Option<OutputBatch<1>> {
    let addr = ptr as usize;
    if addr <= u16::MAX as usize || overlaps_header(addr, 8) {
        return None;
    }
    let out = OutputBatch::capture([(addr, 8)])?;
    out.publish([&[0; 8]]).then_some(out)
}

fn compile(graph: &FlattenedEffectGraph) -> Result<Compiled, HRESULT> {
    let mut inputs = Vec::with_capacity(graph.subgraphs.len());
    for sg in &graph.subgraphs {
        let &[index] = sg.node_indices.as_slice() else {
            return Err(E_NOTIMPL);
        };
        let node = graph.nodes.get(index as usize).ok_or(E_INVALIDARG)?;
        if EFFECT_TYPES[node.effect_type_idx].clsid != CLSID_D2D1GaussianBlur {
            return Err(E_NOTIMPL);
        }
        let &[binding] = sg.inputs.as_slice() else {
            return Err(E_INVALIDARG);
        };
        let input_type = if binding.is_subgraph {
            INPUT_TYPE_SUBGRAPH
        } else {
            INPUT_TYPE_NAMED_INPUT
        };
        if node.inputs.as_slice()
            != [NodeInput {
                input_type,
                index: binding.index,
            }]
        {
            return Err(E_INVALIDARG);
        }
        inputs.push(binding);
    }
    // ShaderStats at object+0x30 is initialized to zero (0x796a). With
    // zero linked shaders the three DIVSS averages at 0x810a..0x8154
    // produce x86 indefinite NaNs. Expose a borrowed copy for slot 11.
    let stats = ProcessView::new(24).ok_or(E_OUTOFMEMORY)?;
    unsafe {
        stats.as_ptr().cast::<[u32; 6]>().write_unaligned([
            0,
            0,
            0,
            0xffc0_0000,
            0xffc0_0000,
            0xffc0_0000,
        ]);
    }
    Ok(Compiled { inputs, stats })
}

pub unsafe extern "win64" fn CompileEffectDescription(
    description: *const c_void,
    result: *mut *mut c_void,
) -> HRESULT {
    let Some(out) = capture_output(result) else {
        return E_POINTER;
    };
    let Some(graph) = lookup_effect_graph(description) else {
        return E_INVALIDARG;
    };
    let state = match compile(&graph) {
        Ok(state) => Arc::new(state),
        Err(hr) => return hr,
    };
    let table = match graph.revision {
        Revision::Dcomp14393 => rs1_vtable(),
        Revision::Wuc17763 => vtable(),
    };
    let obj = match LIVE.alloc(table, state.clone()) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };
    if !out.publish([&(obj as usize).to_ne_bytes()]) {
        LIVE.release_pinned(obj, &state);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn add_ref(this: *mut c_void) -> u32 {
    LIVE.add_ref(this)
}

unsafe extern "win64" fn release(this: *mut c_void) -> u32 {
    LIVE.release(this).0
}

unsafe extern "win64" fn count(this: *mut c_void) -> u32 {
    LIVE.pin(this).map_or(0, |state| state.inputs.len() as u32)
}

// Slot 3 uses Win64 member sret. Retail dereferences a missing shader
// blob for external subgraphs (0x5fa4). Reject that invalid request.
unsafe extern "win64" fn shader_body(
    _this: *mut c_void,
    _out: *mut c_void,
    _sg: u32,
) -> *mut c_void {
    null_mut()
}

unsafe fn binding(this: *mut c_void, sg: u32) -> Option<SubgraphInput> {
    LIVE.pin(this)?.inputs.get(sg as usize).copied()
}

unsafe extern "win64" fn input_count(this: *mut c_void, sg: u32) -> u32 {
    u32::from(binding(this, sg).is_some())
}

unsafe extern "win64" fn flags(this: *mut c_void, sg: u32) -> u32 {
    const EXTERNAL: u32 = 1;
    binding(this, sg).map_or(0, |_| EXTERNAL)
}

unsafe extern "win64" fn mapping(this: *mut c_void, sg: u32, input: u32, is_sg: *mut u8) -> u32 {
    let Some(b) = binding(this, sg) else { return 0 };
    if input == 0 && publish_field(is_sg as usize, &[u8::from(b.is_subgraph)]) {
        b.index
    } else {
        0
    }
}

// SurfaceData is value-initialized (0xb137) and remains zero on this path.
// Both queries accept independently nullable outputs. Publish all present
// fields together, preserving the one-byte Windows enum stores.
unsafe fn surface<const N: usize>(
    this: *mut c_void,
    sg: u32,
    input: u32,
    mut fields: [(usize, usize); N],
) -> u8 {
    if input != 0 || binding(this, sg).is_none() {
        return 0;
    }
    let mut unused = [0u32; N];
    for ((addr, len), slot) in fields.iter_mut().zip(&mut unused) {
        if *addr == 0 {
            *addr = slot as *mut u32 as usize;
        } else if overlaps_header(*addr, *len) {
            return 0;
        }
    }
    if let Some(out) = OutputBatch::capture(fields) {
        let _ = out.publish(fields.map(|(_, n)| &[0u8; 4][..n]));
    }
    0
}

unsafe extern "win64" fn clamp(
    this: *mut c_void,
    sg: u32,
    input: u32,
    x: *mut u8,
    y: *mut u8,
) -> u8 {
    surface(this, sg, input, [(x as usize, 1), (y as usize, 1)])
}

unsafe extern "win64" fn displacement(
    this: *mut c_void,
    sg: u32,
    input: u32,
    scale: *mut f32,
    x: *mut u8,
    y: *mut u8,
    source: *mut u32,
) -> u8 {
    surface(
        this,
        sg,
        input,
        [
            (scale as usize, 4),
            (x as usize, 1),
            (y as usize, 1),
            (source as usize, 4),
        ],
    )
}

// External subgraphs have no constant buffer. Slot 10 requires a nonempty
// buffer (0x7656); return null rather than throwing a C++ range exception.
unsafe extern "win64" fn buffer_size(_this: *mut c_void, _sg: u32) -> u32 {
    0
}
unsafe extern "win64" fn buffer(_this: *mut c_void, _sg: u32) -> *const c_void {
    null()
}

unsafe extern "win64" fn stats(this: *mut c_void) -> *const c_void {
    LIVE.pin(this).map_or(null(), |state| state.stats.as_ptr())
}

// dcomp.dll 14393.1378: GetPixelShaderBlob (d5660 -> d549c) checks the
// index first. It clears the output before testing the external flag and
// never reads the lights mask on that branch.
unsafe extern "win64" fn pixel_shader(
    this: *mut c_void,
    sg: u32,
    _mode: u32,
    _lights: *const c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if binding(this, sg).is_none() {
        return E_INVALIDARG;
    }
    if capture_output(out).is_none() {
        return E_POINTER;
    }
    E_FAIL
}

// InputBindings at cccba..cccee contains two unassigned shader registers
// followed by the ordinary source mapping. GetInputBindings (ce960) writes
// both signed indices; GetInputMapping (ce9c0) reads the other two fields.
unsafe extern "win64" fn registers(
    this: *mut c_void,
    sg: u32,
    input: u32,
    texture: *mut i32,
    sampler: *mut i32,
) {
    let fields = [(texture as usize, 4), (sampler as usize, 4)];
    if input != 0
        || binding(this, sg).is_none()
        || fields.iter().any(|&(p, n)| overlaps_header(p, n))
    {
        return;
    }
    if let Some(out) = OutputBatch::capture(fields) {
        let _ = out.publish([&(-1i32).to_le_bytes(); 2]);
    }
}

// The empty constant buffer is global in RS1 (55590/55580).
unsafe extern "win64" fn global_size(_this: *mut c_void) -> u32 {
    0
}
unsafe extern "win64" fn global_data(_this: *mut c_void) -> *const c_void {
    null()
}

fn rs1_vtable() -> *const usize {
    // RVA f0a68. ShaderStats at ICompiledEffect+68 has the same 24-byte
    // layout and zero-divisor averages (ccd20..ccda9) as 17763.
    static TABLE: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            add_ref as *const () as usize,
            release as *const () as usize,
            pixel_shader as *const () as usize,
            count as *const () as usize,
            input_count as *const () as usize,
            flags as *const () as usize,
            registers as *const () as usize,
            mapping as *const () as usize,
            global_size as *const () as usize,
            global_data as *const () as usize,
            stats as *const () as usize,
        ]
    })
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            add_ref as *const () as usize,
            release as *const () as usize,
            count as *const () as usize,
            shader_body as *const () as usize,
            input_count as *const () as usize,
            flags as *const () as usize,
            mapping as *const () as usize,
            clamp as *const () as usize,
            displacement as *const () as usize,
            buffer_size as *const () as usize,
            buffer as *const () as usize,
            stats as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_compilation_checks_bindings_and_owns_the_result() {
        let mut graph = FlattenedEffectGraph {
            revision: Revision::Wuc17763,
            named_inputs: vec![NamedInput {
                name: "Source".into(),
                transform_node_index: -1,
                has_border: false,
            }],
            subgraphs: vec![EffectSubgraph {
                node_indices: vec![0],
                inputs: Vec::new(),
                has_gaussian_blur: true,
            }],
            nodes: vec![EffectNode {
                effect_type_idx: find_effect_type_index(CLSID_D2D1GaussianBlur).unwrap(),
                subgraph_index: 0,
                inputs: vec![NodeInput {
                    input_type: INPUT_TYPE_NAMED_INPUT,
                    index: 0,
                }],
                animatable_masks: vec![0; 3],
                raw_props: vec![0; 12],
            }],
            animatable_props: vec![],
        };
        assert!(matches!(compile(&graph), Err(E_INVALIDARG)));
        graph.subgraphs[0].inputs.push(SubgraphInput {
            is_subgraph: false,
            index: 1,
        });
        assert!(matches!(compile(&graph), Err(E_INVALIDARG)));
        graph.subgraphs[0].inputs[0].index = 0;
        let wire = serialize_graph(&graph).unwrap();
        unsafe {
            let mut desc = null_mut();
            assert_eq!(
                DeserializeEffectDescription(wire.as_ptr().cast(), wire.len() as u32, &mut desc),
                S_OK
            );
            assert_eq!(CompileEffectDescription(desc, desc.cast()), E_POINTER);
            let mut obj = null_mut();
            assert_eq!(CompileEffectDescription(desc, &mut obj), S_OK);
            assert_eq!(fx_desc_release(desc), 0);
            assert_eq!(count(obj), 1);
            assert_eq!(flags(obj, 0), 1);
            assert_eq!(flags(obj, 1), 0);
            let mut scale = 1.0;
            let mut channel = 255;
            let mut source = 5;
            assert_eq!(
                displacement(obj, 0, 0, &mut scale, &mut channel, null_mut(), &mut source),
                0
            );
            assert_eq!((scale, channel, source), (0.0, 0, 0));
            channel = 255;
            assert_eq!(clamp(obj, 0, 0, &mut channel, obj.cast()), 0);
            assert_eq!(channel, 255);
            let view = stats(obj);
            assert!(crate::heap::borrowed(view.cast_mut()));
            assert_eq!(
                view.cast::<[u32; 6]>().read_unaligned(),
                [0, 0, 0, 0xffc00000, 0xffc00000, 0xffc00000]
            );
            assert_eq!(release(obj), 0);
            assert!(!crate::heap::borrowed(view.cast_mut()));
            assert_eq!(count(obj), 0);
        }
    }
}
