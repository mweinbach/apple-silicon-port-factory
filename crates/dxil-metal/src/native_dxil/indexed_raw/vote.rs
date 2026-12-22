//! Keep every member of a wave or threadgroup at the same check, even
//! through a bypass, divergent loop or early source return. Only the lanes
//! executing the source load may reject a view. The whole collective then
//! exits before a peer could observe a partial reduction or shared result.
use super::{Plan, Shader};
use crate::{
    native_dxil::{emit, memory, wave},
    DescriptorRangeType as Class,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Vote {
    Quad,
    Wave,
    Group,
}

fn shared_words(ir: &Shader) -> u64 {
    ir.globals
        .values()
        .filter(|g| g.initial.is_none())
        .map(|g| u64::from(g.words))
        .sum()
}

impl Vote {
    pub(in super::super) fn for_shader(ir: &Shader) -> Option<Self> {
        if shared_words(ir) != 0 {
            Some(Self::Group)
        } else if ir.blocks.iter().any(|b| wave::call_site(b).is_some()) {
            Some(Self::Wave)
        } else {
            None
        }
    }

    pub(in super::super) fn any(self, test: &str) -> String {
        match self {
            Self::Quad => format!("quad_any({test})"),
            Self::Wave => format!("simd_any({test})"),
            Self::Group => format!("pf_group_any(&pf_vote, local_index, {test})"),
        }
    }
}

pub(in super::super) fn supported(ir: &Shader, plan: &Plan) -> bool {
    if plan.memory.group_sync || plan.memory.masked_sync.is_some() {
        return false;
    }
    match Vote::for_shader(ir) {
        Some(Vote::Quad) => false,
        None => true,
        Some(Vote::Wave) => emit::can_mask(ir),
        // An extra group rendezvous cannot be inserted around polling or
        // interlocked publication. Reserve one word within the same 32 KiB
        // limit as the storage verifier. Leave other entries unchanged.
        Some(Vote::Group) => {
            shared_words(ir) < memory::MAX_SHARED_WORDS
                && plan.memory.atomics.is_empty()
                && !plan
                    .access
                    .iter()
                    .any(|a| a.atomic || (a.class == Class::Uav && a.read))
                && emit::can_mask(ir)
        }
    }
}

// Every call is outside the source mask. Order reset, publication, and
// observation. All threads must finish reading before the next reset.
pub(in super::super) const GROUP_ANY: &str = r#"
inline bool pf_group_any(threadgroup atomic_uint* flag, uint lane, bool value) {
    bool any_in_simd = simd_any(value);
    if (lane == 0u) atomic_store_explicit(flag, 0u, memory_order_relaxed);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (simd_is_first() && any_in_simd) atomic_store_explicit(flag, 1u, memory_order_relaxed);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    bool result = atomic_load_explicit(flag, memory_order_relaxed) != 0u;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    return result;
}
"#;
