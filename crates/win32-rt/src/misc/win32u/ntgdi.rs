//! Verified `NtGdi*` win32u syscalls replacing Wine 12 `-syscall` stubs.
//!
//! Submodules cover:
//! - `monitors`: physical monitor enumeration and DDC/CI (`NTSTATUS`)
//! - `dc_ops`: GDI init, device caps/width, monochrome query, layout/transform,
//!   object enumeration, stock attributes, and vis-rgn uniqueness
//! - `icm`: GDI color transforms and bitmap gamut checks backed by `mscms`
//! - `halftone`: WDK 8-bpp format and CMY mask halftone palettes
//! - `ddi`: `BRUSHOBJ`, `XLATEOBJ`, `EngComputeGlyphSet`, `EngGradientFill`,
//!   `EngPlgBlt`, `PATHOBJ` clip lines, and `STROBJ` enumeration

mod dc_ops;
mod ddi;
mod halftone;
mod icm;
mod monitors;

pub use dc_ops::{
    DevCaps, NtGdiClearBitmapAttributes, NtGdiClearBrushAttributes, NtGdiDdQueryVisRgnUniqueness,
    NtGdiEnumObjects, NtGdiGetDeviceCapsAll, NtGdiGetDeviceWidth, NtGdiInit, NtGdiMirrorWindowOrg,
    NtGdiMonoBitmap, NtGdiSetBitmapAttributes, NtGdiSetBrushAttributes, NtGdiSetSizeDevice,
    NtGdiUpdateTransform,
};
pub use ddi::{
    NtGdiBRUSHOBJ_DeleteRbrush, NtGdiBRUSHOBJ_pvAllocRbrush, NtGdiBRUSHOBJ_pvGetRbrush,
    NtGdiBRUSHOBJ_ulGetBrushColor, NtGdiEngComputeGlyphSet, NtGdiEngGradientFill, NtGdiEngPlgBlt,
    NtGdiPATHOBJ_bEnumClipLines, NtGdiPATHOBJ_vEnumStartClipLines, NtGdiSTROBJ_bEnum,
    NtGdiSTROBJ_bEnumPositionsOnly, NtGdiSTROBJ_bGetAdvanceWidths, NtGdiSTROBJ_dwGetCodePage,
    NtGdiSTROBJ_vEnumStart, NtGdiXLATEOBJ_cGetPalette,
};
pub use halftone::{NtGdiHT_Get8BPPFormatPalette, NtGdiHT_Get8BPPMaskPalette};
pub use icm::{NtGdiCheckBitmapBits, NtGdiCreateColorTransform, NtGdiDeleteColorTransform};
pub use monitors::{
    NtGdiDDCCIGetCapabilitiesString, NtGdiDDCCIGetCapabilitiesStringLength,
    NtGdiDDCCIGetTimingReport, NtGdiDDCCIGetVCPFeature, NtGdiDDCCISetVCPFeature,
    NtGdiGetNumberOfPhysicalMonitors, NtGdiGetPhysicalMonitorDescription,
    NtGdiGetPhysicalMonitors,
};

#[cfg(test)]
mod tests;
