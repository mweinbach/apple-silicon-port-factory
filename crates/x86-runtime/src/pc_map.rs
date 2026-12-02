//! Public opt-in native PC range -> guest instruction RVA/form mapping API.

#[cfg(target_arch = "aarch64")]
pub use crate::emu::aot::pc_map::{
    current_codegen_hash, decode_guest_form, decode_sub_off, enable_pcmap_emit, encode_sub_off,
    find_span, inspect_aot_file_sites, parse_site_tag, pcmap_emit_enabled, AotModuleIdentity,
    NativeInsnSpan, NativeSpanKind, NativeSpanSection, PcMapSource, ResolvedPcSite,
};
#[cfg(target_arch = "aarch64")]
pub use crate::emu::aot::{live_module_identities, resolve_live_pc_site};

#[cfg(not(target_arch = "aarch64"))]
pub fn current_codegen_hash() -> u64 {
    0
}

#[cfg(not(target_arch = "aarch64"))]
pub fn enable_pcmap_emit() {}

#[cfg(not(target_arch = "aarch64"))]
pub fn pcmap_emit_enabled() -> bool {
    false
}
