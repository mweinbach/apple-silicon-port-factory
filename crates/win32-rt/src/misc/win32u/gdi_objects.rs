//! Additional verified `NtGdi*` win32u syscalls backed by real in-process
//! GDI surface, printer-banding, palette/color-space, DC, and UFI font state.
//!
//! Submodules:
//! - `eng`: WDK `EngTextOut`, `EngMarkBandingSurface`, `NtGdiDoBanding`, and
//!   `NtGdiGetPerBandInfo`
//! - `dc_color`: `NtGdiColorCorrectPalette`, `NtGdiGetColorSpaceforBitmap`,
//!   and `NtGdiMakeInfoDC`
//! - `fonts`: Universal Font ID (`UFI`) queries/linking/remote-font hooks and
//!   `NtGdiGetWidthTable`

mod dc_color;
mod eng;
mod fonts;

pub use dc_color::{
    NtGdiColorCorrectPalette, NtGdiGetColorSpaceforBitmap, NtGdiMakeInfoDC,
};
pub use eng::{
    NtGdiDoBanding, NtGdiEngMarkBandingSurface, NtGdiEngTextOut, NtGdiGetPerBandInfo, PerBandInfo,
};
pub use fonts::{
    NtGdiAddRemoteFontToDC, NtGdiAddRemoteMMInstanceToDC, NtGdiAnyLinkedFonts,
    NtGdiForceUFIMapping, NtGdiGetLinkedUFIs, NtGdiGetUFI, NtGdiGetUFIPathname, NtGdiGetWidthTable,
    NtGdiQueryFonts, NtGdiRemoveMergeFont, NtGdiSetLinkedUFIs, NtGdiUnmapMemFont, UniversalFontId,
    WidthData,
};

#[cfg(test)]
mod tests;
