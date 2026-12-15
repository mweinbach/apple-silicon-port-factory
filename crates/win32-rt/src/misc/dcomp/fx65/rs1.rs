//! AMD64 dcomp.dll 10.0.14393.1378, PDB C3AB3C745FF845F797E17C8DF4F1B5871.
//! Serialize (caa34, ca17c, ca6fc) omits both the named-input border byte
//! and the node subgraph DWORD found in 17763. The first byte after the
//! source's transform index is a nonzero subgraph count, not a border flag.
//! Accept only one untransformed named source and a chain of hard-border
//! GaussianBlur nodes (Validate d7d70). No animatable properties.
use super::*;

pub(super) fn source(stage: usize) -> NodeInput {
    match stage {
        0 => NodeInput {
            input_type: INPUT_TYPE_NAMED_INPUT,
            index: 0,
        },
        _ => NodeInput {
            input_type: INPUT_TYPE_SUBGRAPH,
            index: stage as u32 - 1,
        },
    }
}

pub(super) fn chain_stage(
    stage: usize,
    nodes: &[u32],
    inputs: &[SubgraphInput],
    blurred: bool,
) -> bool {
    blurred
        && nodes == [stage as u32]
        && matches!(inputs, [input] if input.is_subgraph == (stage != 0) && input.index == source(stage).index)
}

// GetInputTransform (d1fd1) writes the identity when transform_node_index < 0.
unsafe extern "win64" fn transform(this: *const c_void, index: u32, matrix: *mut f32) {
    if index != 0 || lookup_effect_graph(this).is_none() {
        return;
    }
    let mut identity = [0u8; 24];
    identity[..4].copy_from_slice(&1f32.to_le_bytes());
    identity[12..16].copy_from_slice(&1f32.to_le_bytes());
    compiled::publish_field(matrix as usize, &identity);
}

// d2310: an out-of-range property leaves the optional index untouched.
unsafe extern "win64" fn transform_property(
    _this: *const c_void,
    _property: u32,
    _index: *mut u32,
) -> u8 {
    0
}

unsafe extern "win64" fn blurred(this: *const c_void, index: u32, subsequent: u8) -> u8 {
    let Some(graph) = lookup_effect_graph(this) else {
        return 0;
    };
    let Some(tail) = graph.subgraphs.get(index as usize..) else {
        return 0;
    };
    let count = if subsequent != 0 { tail.len() } else { 1 };
    u8::from(tail.iter().take(count).any(|s| s.has_gaussian_blur))
}

unsafe extern "win64" fn type_name(this: *const c_void, index: u32) -> *const u8 {
    let Some(graph) = lookup_effect_graph(this) else {
        return null();
    };
    match graph.nodes.get(index as usize) {
        Some(node) if EFFECT_TYPES[node.effect_type_idx].clsid == CLSID_D2D1GaussianBlur => {
            b"GaussianBlur\0".as_ptr()
        } // ca8b0 -> 559f0
        _ => null(),
    }
}

// IEffectDescription RVA f0998. The serialized-buffer interface at f0968
// retains the common AddRef, Release, GetSize, GetBuffer slot order.
pub(super) fn description_table() -> *const usize {
    static TABLE: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            fx_desc_add_ref as *const () as usize,
            fx_desc_release as *const () as usize,
            fx_desc_get_animatable_property_count as *const () as usize,
            fx_desc_get_animatable_property_desc as *const () as usize,
            fx_desc_get_graph_input_count as *const () as usize,
            fx_desc_get_input_name as *const () as usize,
            transform as *const () as usize,
            fx_desc_get_subgraph_count as *const () as usize,
            fx_desc_get_subgraph_input_count as *const () as usize,
            fx_desc_find_animatable_property as *const () as usize,
            fx_desc_find_input as *const () as usize,
            transform_property as *const () as usize,
            fx_desc_is_input_transformed as *const () as usize,
            blurred as *const () as usize,
            fx_desc_is_externally_implemented_subgraph as *const () as usize,
            fx_desc_create_effect_instance as *const () as usize,
            fx_desc_get_node_count as *const () as usize,
            type_name as *const () as usize,
        ]
    })
}
