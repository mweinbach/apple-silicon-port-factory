//! Large and unsupported native texture-buffer views carry a format tag
//! and a GPU address instead of a texture ID. Generate the format table from
//! the same Rust enum and byte sizes used by the runtime descriptor writer.
use crate::runtime::{SwTypedFormat::*, SWIZZLE_OFFSET, SW_FORMAT_MASK, SW_FORMAT_OFFSET};
use std::fmt::Write;

pub(super) fn helpers(out: &mut String) {
    writeln!(out, "inline uint pf_format(ulong m) {{ return uint(m >> {SW_FORMAT_OFFSET}) & {SW_FORMAT_MASK}u; }}")
        .unwrap();
    writeln!(out, "inline uint pf_swizzle(ulong m) {{ return uint(m >> {SWIZZLE_OFFSET}) & 4095u; }}").unwrap();
    out.push_str(include_str!("typed.metal"));
    out.push_str("inline PFLayout pf_layout(uint fmt) {\n  switch (fmt) {\n");
    // All scalar, packed and sRGB buffer-view DXGI formats are in the
    // standard range 1..=115. Video and sampler-feedback formats are opaque.
    for dxgi in 1..=115 {
        let Some((fmt, bytes)) = crate::runtime::SwTypedFormat::from_dxgi(dxgi) else { continue };
        let (bits, kind, order) = match fmt {
            Native => continue,
            R32Float | R32G32Float | R32G32B32Float | R32G32B32A32Float => (32, "PF_FLOAT", "PF_RGBA"),
            R16Float | R16G16Float | R16G16B16A16Float => (16, "PF_FLOAT", "PF_RGBA"),
            R32Uint | R32G32Uint | R32G32B32Uint | R32G32B32A32Uint => (32, "PF_UINT", "PF_RGBA"),
            R16Uint | R16G16Uint | R16G16B16A16Uint => (16, "PF_UINT", "PF_RGBA"),
            R8Uint | R8G8Uint | R8G8B8A8Uint => (8, "PF_UINT", "PF_RGBA"),
            R32Sint | R32G32Sint | R32G32B32Sint | R32G32B32A32Sint => (32, "PF_INT", "PF_RGBA"),
            R16Sint | R16G16Sint | R16G16B16A16Sint => (16, "PF_INT", "PF_RGBA"),
            R8Sint | R8G8Sint | R8G8B8A8Sint => (8, "PF_INT", "PF_RGBA"),
            R8Unorm | R8G8Unorm | R8G8B8A8Unorm => (8, "PF_UNORM", "PF_RGBA"),
            R16Unorm | R16G16Unorm | R16G16B16A16Unorm => (16, "PF_UNORM", "PF_RGBA"),
            R8Snorm | R8G8Snorm | R8G8B8A8Snorm => (8, "PF_SNORM", "PF_RGBA"),
            R16Snorm | R16G16Snorm | R16G16B16A16Snorm => (16, "PF_SNORM", "PF_RGBA"),
            B8G8R8A8Unorm => (8, "PF_UNORM", "PF_BGRA"),
            B8G8R8X8Unorm => (8, "PF_UNORM", "PF_BGRX"),
            A8Unorm => (8, "PF_UNORM", "PF_ALPHA"),
            R8G8B8A8UnormSrgb => (8, "PF_SRGB", "PF_RGBA"),
            B8G8R8A8UnormSrgb => (8, "PF_SRGB", "PF_BGRA"),
            R10G10B10A2Unorm => (10, "PF_UNORM", "PF_RGBA"),
            R10G10B10A2Uint => (10, "PF_UINT", "PF_RGBA"),
            R11G11B10Float => (11, "PF_FLOAT", "PF_RGBA"),
        };
        writeln!(out, "    case {}u: return PFLayout{{{bytes}, {bits}, {kind}, {order}}};", fmt as u8).unwrap();
    }
    out.push_str("    default: return PFLayout{};\n  }\n}\n");
}
