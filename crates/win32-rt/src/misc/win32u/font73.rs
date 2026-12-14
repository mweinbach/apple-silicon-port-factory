//! Verified guest-local Win64 GDI font-plateau, device gamma-ramp, and
//! metafile-rectangle syscalls for `win32u.dll` (`win32u::font73`).
//!
//! # Implemented exports (5 `win32u.dll` syscalls)
//! - `win32u!NtGdiEnsureDpiDepDefaultGuiFontForPlateau(dpi: i32) -> i32`:
//!   validates Windows DPI plateaus (`120..=480` step `24`, skipping `96` and
//!   all invalid values), lazily creates and caches one real GDI `HFONT` per
//!   plateau slot (`16` slots) scaled via `lfHeight = -((8 * dpi + 36) / 72)`,
//!   and always returns `0` while preserving `LastError`. Exposes lock-free
//!   `pub(crate)` hooks (`default_gui_font_for_current_thread`,
//!   `is_plateau_default_gui_font`) for `gdi32::GetStockObject(DEFAULT_GUI_FONT)`
//!   and `gdi32::DeleteObject`.
//! - `win32u!NtGdiGetGammaRampCapability(hdc: usize) -> BOOL`:
//!   returns `TRUE` for live direct display DCs (`OBJ_DC` with
//!   `DT_RASDISPLAY`) and `FALSE` for NULL, invalid handles, non-DC handles,
//!   memory DCs (`OBJ_MEMDC`), printer DCs, and metafile DCs while preserving
//!   `LastError`.
//! - `win32u!NtGdiSetPrivateDeviceGammaRamp(hdc: usize, ramp: *const u16, check_range: BOOL) -> BOOL`:
//!   validates `hdc` as a direct display DC and reads `0x600` bytes (`768`
//!   little-endian `u16` entries) with checked unaligned guest I/O. When
//!   `check_range != FALSE`, enforces `|ramp[c][i] - (i << 8)| <= 0x8000`
//!   across all 3 channels. An exact identity ramp clears the stored private
//!   ramp; any other valid ramp is stored per live DC for composition by
//!   `NtGdiGetAppliedDeviceGammaRamp`, preserving `LastError`.
//! - `win32u!NtGdiGetAppliedDeviceGammaRamp(hdc: usize, ramp: *mut u16) -> BOOL`:
//!   validates `ramp != NULL` and direct display `hdc` (setting
//!   `ERROR_INVALID_PARAMETER` on failure), composes the DC's live public
//!   gamma ramp (`gdi32::GetDeviceGammaRamp`, including `SetDeviceGammaRamp`
//!   and `NtGdiDdDDISetGammaRamp` overrides) with any active private gamma
//!   ramp via `applied[c][i] = private[c][public[c][i] >> 8]`, and writes
//!   `0x600` bytes with checked unaligned guest I/O (setting
//!   `ERROR_CANTWRITE` (`0x3F5`) on unwritable guest output, preserving
//!   `LastError` on success).
//! - `win32u!NtGdiConvertMetafileRect(hdc: usize, prect: *mut GdiRect) -> i32`:
//!   reads a 16-byte `RECTL` with checked unaligned guest I/O, transforms
//!   endpoints through the live DC's `WORLD_TO_DEVICE` (`0x204`) transform
//!   into 28.4 fixed-point `POINTFIX`, orders `(x0 <= x1, y0 <= y1)`,
//!   subtracts `1` device pixel (`0x10`) from `(x1, y1)` for inclusive
//!   metafile bounds, transforms back through `DEVICE_TO_WORLD` (`0x402`),
//!   and writes the updated `RECTL` back. Returns `2` when non-empty after
//!   shrinking, `1` when collapsed (`x1 < x0 || y1 < y0`), or `0` with
//!   `ERROR_INVALID_PARAMETER` on invalid DC, singular transform, or bad
//!   guest pointer.
//!
//! # Primary factual ABI evidence (static read-only binary inspection)
//! - Verified Windows 11 `10.0.26100.863` x64 `win32kfull.sys` (`qnt2bcs5`,
//!   ImageBase `0x1c0000000`) and `win32kbase.sys` (`pexk4xyk`):
//!   - `win32kfull!NtGdiEnsureDpiDepDefaultGuiFontForPlateau`
//!     (`0x1c0327440..0x1c032744f`),
//!     `GreEnsureDpiDepDefaultGuiFontForPlateau` (`0x1c02fab00..0x1c02fabd1`),
//!     and `CreateDpiDepDefaultGuiFont` (`0x1c03d4d78..0x1c03d4f86`):
//!     proves 1-arg `(int dpi) -> int` always returning `0`, exact plateau
//!     filter (`dpi != 96`, `dpi % 24 == 0`, `(dpi - 120) as u32 <= 0x168`,
//!     16 slots in `Gre::Base::Globals() + 0xbd0`), base `8` pt height scaled
//!     as `-((8 * dpi + 36) / 72)` (`0x1c03d4df0`, `0x1c03d4f51..0x1c03d4f6a`),
//!     weight `400` (`0x190`), italic `0`, and `GreGetStockObject`
//!     (`win32kbase.sys` `0x1c0032d20..0x1c0032dec`) DPI-unaware fallback.
//!   - `win32kfull!NtGdiConvertMetafileRect` (`0x1c023ab10..0x1c023ad47`):
//!     proves 2-arg `(HDC hdc, RECTL *prect) -> INT`, `0x10`-byte probe/read
//!     and probe/write (`GreProbeAndReadFromUntrustedVa` /
//!     `GreProbeAndWriteToUntrustedVa`), `DC::QuickInitXform(0x204)` ->
//!     `EXFORMOBJ::bXform(POINTL->POINTFIX, 2)`, endpoint ordering
//!     (`0x1c023ac3d..0x1c023ac5a`, `0x1c023ad06..0x1c023ad27`), `-0x10`
//!     shrink on right/bottom (`0x1c023ac60..0x1c023ac6a`), tri-state return
//!     (`2` non-empty, `1` collapsed at `0x1c023ad28`, `0` + `EngSetLastError(0x57)`
//!     at `0x1c023ad32`), and `DC::QuickInitXform(0x402)` ->
//!     `EXFORMOBJ::bXform(POINTFIX->POINTL, 2)`.
//! - Verified Windows `10.0.17763.802` x64 `win32kbase.sys` (`s4f3gs9n`,
//!   ImageBase `0x1c0000000`):
//!   - `NtGdiGetGammaRampCapability` (`0x1c009b560..0x1c009b63e`):
//!     proves 1-arg `(HDC) -> BOOL`, direct-DC check (`dc+0x20 == 0`), PDEV
//!     capability check, preserving `LastError`.
//!   - `NtGdiSetPrivateDeviceGammaRamp` (`0x1c0002570..0x1c0002914`,
//!     range check `0x1c00baf66..0x1c00bafb8`, identity clear
//!     `0x1c00bafd9..0x1c00bb025`): proves 3-arg `(HDC, const WORD *ramp,
//!     BOOL check_range) -> BOOL`, `0x600`-byte ramp copy, direct-DC gate,
//!     per-entry `[(i << 8) - 0x8000, (i << 8) + 0x8000]` range check when
//!     `check_range != 0`, identity ramp clearing `0x6a0`, and composition
//!     `applied[c][i] = private[c][public[c][i] >> 8]` (`0x1c0002870..0x1c0002914`).
//!   - `NtGdiGetAppliedDeviceGammaRamp` (`0x1c010d880..0x1c010da44`):
//!     proves 2-arg `(HDC, WORD *ramp) -> BOOL`, NULL `ramp` or non-direct/
//!     invalid DC -> `EngSetLastError(0x57)` + `FALSE`, unwritable `ramp` ->
//!     `EngSetLastError(0x3F5)` + `FALSE`, returning composed/private/public/
//!     identity `0x600`-byte ramp.
//!
//! # Documented limits & audited skipped symbols
//! - `NtGdiEnsureDpiDepDefaultGuiFontForPlateau`: uses the runtime's
//!   `"Segoe UI"` default GUI face (matching `gdi32::stock_font`) without
//!   reading host Windows registry overrides.
//! - `NtGdiSetPrivateDeviceGammaRamp` / `NtGdiGetAppliedDeviceGammaRamp`:
//!   stores guest-local per-DC private ramps and composes them with guest
//!   public ramps (`SetDeviceGammaRamp` / `NtGdiDdDDISetGammaRamp`) without
//!   mutating host macOS/iOS display hardware LUTs.
//! - Intentionally skipped remaining font/brush/color/text `win32u.dll`
//!   exceptions (verified via static disassembly of Win11 `10.0.26100.863`
//!   `win32kfull.sys`):
//!   - `NtGdiBRUSHOBJ_hGetColorTransform` (`0x1c00c6df0`, `0x1c00c6e60`) and
//!     `NtGdiXLATEOBJ_hGetColorTransform` (`0x1c032b000`, `0x1c025a060`):
//!     look up kernel-private UMPD `EBRUSHOBJ`/`EXLATEOBJ` extensions
//!     (`+0x40`/`+0x48`) for ICM `CMTRANS_TYPE` (`0xe`) handles; no UMPD
//!     kernel printer-driver callback host exists in our guest runtime, so
//!     implementing them would be constant-NULL / failure-only.
//!   - `NtGdiWaitForTextReady` (`0x1c0262040`, callee `0x1c00b78bc`): 0-arg
//!     wait on kernel font-driver startup events (`0x5ea0`/`0x5ea8`); without
//!     asynchronous kernel font-driver boot it would be a constant `TRUE` noop.
//!   - `NtUserLW_LoadFonts` (`0x1c01a9ff0`): Winlogon/CSRSS session-init font
//!     loader with no guest-local observable consumer.
//!   - `NtUserSetDesktopColorTransform` (`0x1c02a5940`) and
//!     `NtUserSetWatermarkStrings` (`0x1c0260d30`, `0x1c02bc064`): write-only
//!     DWM/CSRSS desktop calls with no guest getter (unconsumed state).

use crate::kernel32::memory;
use crate::misc::gdi32::{self, GdiRect, XFORM};
use crate::teb;
use crate::types::{err, BOOL, FALSE, TRUE};
use crate::user32::{guest, misc as u32_misc, window};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

const PLATEAU_MIN_DPI: i32 = 120;
const PLATEAU_MAX_DPI: i32 = 480;
const PLATEAU_STEP: i32 = 24;
const PLATEAU_SLOTS: usize = 16; // 120, 144, ..., 480

const OBJ_DC: u32 = 3;
const OBJ_FONT: u32 = 6;
const TECHNOLOGY: i32 = 2;
const DT_RASDISPLAY: i32 = 1;

const GAMMA_RAMP_ENTRIES: usize = 768; // 3 channels * 256 u16 entries
const GAMMA_RAMP_BYTES: usize = GAMMA_RAMP_ENTRIES * 2; // 0x600 bytes
const GAMMA_RANGE_DELTA: i32 = 0x8000;
const ERROR_CANTWRITE: u32 = 0x03F5; // 1013

const XFORM_WORLD_TO_DEVICE: u32 = 0x204;
const XFORM_DEVICE_TO_WORLD: u32 = 0x402;
const FIX_ONE_PIXEL: i32 = 16; // 1.0 device pixel in 28.4 POINTFIX
const RECTL_BYTES: usize = std::mem::size_of::<GdiRect>();
const LOGFONTW_BYTES: usize = 92;

const DEFAULT_GUI_FACE: &str = "Segoe UI";
const DEFAULT_GUI_WEIGHT: i32 = 400; // FW_NORMAL (0x190)
const DEFAULT_GUI_PITCH_AND_FAMILY: u8 = 2; // VARIABLE_PITCH

static PLATEAU_FONTS: [AtomicUsize; PLATEAU_SLOTS] =
    [const { AtomicUsize::new(0) }; PLATEAU_SLOTS];

fn plateau_create_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[inline]
fn plateau_slot(dpi: i32) -> Option<usize> {
    if dpi == 96
        || dpi < PLATEAU_MIN_DPI
        || dpi > PLATEAU_MAX_DPI
        || (dpi % PLATEAU_STEP) != 0
    {
        return None;
    }
    Some(((dpi - PLATEAU_MIN_DPI) / PLATEAU_STEP) as usize)
}

#[inline]
fn default_gui_font_height(dpi: i32) -> i32 {
    // Matches win32kfull.sys 0x1c03d4df0 + 0x1c03d4f51..0x1c03d4f6a:
    // -(8 * dpi + 36) / 72 (MulDiv(-8, dpi, 72)).
    -((8 * dpi + 36) / 72)
}

fn encode_default_gui_logfontw(dpi: i32) -> [u8; LOGFONTW_BYTES] {
    let mut lf = [0u8; LOGFONTW_BYTES];
    lf[0..4].copy_from_slice(&default_gui_font_height(dpi).to_le_bytes());
    lf[16..20].copy_from_slice(&DEFAULT_GUI_WEIGHT.to_le_bytes());
    lf[27] = DEFAULT_GUI_PITCH_AND_FAMILY;
    for (idx, unit) in DEFAULT_GUI_FACE.encode_utf16().take(31).enumerate() {
        let off = 28 + idx * 2;
        lf[off..off + 2].copy_from_slice(&unit.to_le_bytes());
    }
    lf
}

#[inline]
unsafe fn is_live_font(hfont: usize) -> bool {
    if hfont == 0 {
        return false;
    }
    let saved = teb::last_error();
    let ok = gdi32::GetObjectType(hfont) == OBJ_FONT;
    teb::set_last_error(saved);
    ok
}

/// Ensures and returns the cached DPI-dependent `DEFAULT_GUI_FONT` `HFONT`
/// for a valid Windows DPI plateau (`120..=480` step `24`).
unsafe fn ensure_dpi_dep_default_gui_font(dpi: i32) -> Option<usize> {
    let slot = plateau_slot(dpi)?;
    let existing = PLATEAU_FONTS[slot].load(Ordering::Acquire);
    if is_live_font(existing) {
        return Some(existing);
    }
    let _guard = plateau_create_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let existing = PLATEAU_FONTS[slot].load(Ordering::Acquire);
    if is_live_font(existing) {
        return Some(existing);
    }
    let saved = teb::last_error();
    let lf = encode_default_gui_logfontw(dpi);
    let hfont = gdi32::CreateFontIndirectW(lf.as_ptr());
    teb::set_last_error(saved);
    if hfont != 0 {
        gdi32::set_system_object(hfont, true);
        PLATEAU_FONTS[slot].store(hfont, Ordering::Release);
        Some(hfont)
    } else {
        None
    }
}

/// Resolves the DPI-dependent `DEFAULT_GUI_FONT` for the calling thread's
/// current DPI awareness context (for `gdi32::GetStockObject(DEFAULT_GUI_FONT)`).
/// Returns `None` for DPI-unaware threads or non-plateau / 96 DPI so the
/// caller falls back to the base 96-DPI `DEFAULT_GUI_FONT` stock handle.
pub(crate) unsafe fn default_gui_font_for_current_thread() -> Option<usize> {
    let saved = teb::last_error();
    let ctx = u32_misc::GetThreadDpiAwarenessContext();
    let awareness = u32_misc::GetAwarenessFromDpiAwarenessContext(ctx);
    let result = if awareness <= 0 {
        None
    } else {
        let ctx_dpi = u32_misc::GetDpiFromDpiAwarenessContext(ctx);
        let dpi = if ctx_dpi != 0 { ctx_dpi } else { window::dpi() };
        ensure_dpi_dep_default_gui_font(dpi as i32)
    };
    teb::set_last_error(saved);
    result
}

/// Lazily creates and caches the DPI-dependent `DEFAULT_GUI_FONT` stock font
/// for a valid Windows DPI plateau (`120..=480` step `24`) and always returns
/// `0` while preserving `LastError` (`win32kfull.sys` `0x1c0327440`,
/// `GreEnsureDpiDepDefaultGuiFontForPlateau` `0x1c02fab00`).
pub unsafe extern "win64" fn NtGdiEnsureDpiDepDefaultGuiFontForPlateau(dpi: i32) -> i32 {
    let _ = ensure_dpi_dep_default_gui_font(dpi);
    0
}

#[inline]
unsafe fn is_direct_display_dc(hdc: usize) -> bool {
    if hdc == 0 {
        return false;
    }
    let saved = teb::last_error();
    let ok = gdi32::GetObjectType(hdc) == OBJ_DC
        && gdi32::GetDeviceCaps(hdc, TECHNOLOGY) == DT_RASDISPLAY;
    teb::set_last_error(saved);
    ok
}

fn is_identity_gamma_ramp(ramp: &[u16; GAMMA_RAMP_ENTRIES]) -> bool {
    for ch in 0..3usize {
        let base = ch * 256;
        for i in 0..256usize {
            if ramp[base + i] != ((i as u16) << 8) {
                return false;
            }
        }
    }
    true
}

fn gamma_ramp_in_range(ramp: &[u16; GAMMA_RAMP_ENTRIES]) -> bool {
    // Matches win32kbase.sys 0x1c00baf66..0x1c00bafb1:
    // each entry must lie within [(i << 8) - 0x8000, (i << 8) + 0x8000].
    for ch in 0..3usize {
        let base = ch * 256;
        for i in 0..256usize {
            let ideal = (i as i32) << 8;
            let val = i32::from(ramp[base + i]);
            if val < ideal - GAMMA_RANGE_DELTA || val > ideal + GAMMA_RANGE_DELTA {
                return false;
            }
        }
    }
    true
}

fn compose_gamma_ramps(
    public_ramp: &[u16; GAMMA_RAMP_ENTRIES],
    private_ramp: &[u16; GAMMA_RAMP_ENTRIES],
) -> [u16; GAMMA_RAMP_ENTRIES] {
    // Matches win32kbase.sys 0x1c0002870..0x1c0002914:
    // applied[ch][i] = private[ch][public[ch][i] >> 8].
    let mut out = [0u16; GAMMA_RAMP_ENTRIES];
    for ch in 0..3usize {
        let base = ch * 256;
        for i in 0..256usize {
            let idx = usize::from(public_ramp[base + i] >> 8);
            out[base + i] = private_ramp[base + idx];
        }
    }
    out
}

/// Queries whether `hdc` refers to a direct display device capable of gamma
/// ramp programming (`win32kbase.sys` `0x1c009b560`). Preserves `LastError`.
pub unsafe extern "win64" fn NtGdiGetGammaRampCapability(hdc: usize) -> BOOL {
    if is_direct_display_dc(hdc) {
        TRUE
    } else {
        FALSE
    }
}

/// Installs or clears the private calibration gamma ramp (`0x600` bytes =
/// `3 x 256` `u16`s) for a direct display DC, optionally enforcing the
/// Windows `±0x8000` per-entry range bound (`win32kbase.sys` `0x1c0002570`).
/// Preserves `LastError`.
pub unsafe extern "win64" fn NtGdiSetPrivateDeviceGammaRamp(
    hdc: usize,
    ramp: *const u16,
    check_range: BOOL,
) -> BOOL {
    if ramp.is_null() {
        return FALSE;
    }
    if !guest::valid(ramp as usize, GAMMA_RAMP_BYTES, false) {
        return FALSE;
    }
    let mut raw = [0u8; GAMMA_RAMP_BYTES];
    if memory::read_guest_io_bytes(ramp.cast::<u8>(), &mut raw).is_err() {
        return FALSE;
    }
    if !is_direct_display_dc(hdc) {
        return FALSE;
    }

    let mut table = [0u16; GAMMA_RAMP_ENTRIES];
    for (dst, chunk) in table.iter_mut().zip(raw.chunks_exact(2)) {
        *dst = u16::from_le_bytes([chunk[0], chunk[1]]);
    }

    if check_range != FALSE && !gamma_ramp_in_range(&table) {
        return FALSE;
    }

    let private = (!is_identity_gamma_ramp(&table)).then(|| Box::new(table));
    gdi32::set_private_gamma_ramp(hdc, private)
}

/// Retrieves the effective applied gamma ramp (`0x600` bytes) for a direct
/// display DC by composing its public ramp (`SetDeviceGammaRamp` /
/// `NtGdiDdDDISetGammaRamp`) with any active private ramp
/// (`NtGdiSetPrivateDeviceGammaRamp`) (`win32kbase.sys` `0x1c010d880`).
pub unsafe extern "win64" fn NtGdiGetAppliedDeviceGammaRamp(
    hdc: usize,
    ramp: *mut u16,
) -> BOOL {
    if ramp.is_null() || !is_direct_display_dc(hdc) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let Some((public_ramp, private_ramp)) = gdi32::gamma_ramps(hdc) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let applied = match private_ramp {
        Some(ref priv_ramp) => compose_gamma_ramps(&public_ramp, priv_ramp),
        None => public_ramp,
    };

    let mut raw = [0u8; GAMMA_RAMP_BYTES];
    for (val, chunk) in applied.iter().zip(raw.chunks_exact_mut(2)) {
        chunk.copy_from_slice(&val.to_le_bytes());
    }

    if !guest::valid(ramp as usize, GAMMA_RAMP_BYTES, true)
        || memory::write_guest_io_bytes(ramp.cast::<u8>(), &raw).is_err()
    {
        teb::set_last_error(ERROR_CANTWRITE);
        return FALSE;
    }
    TRUE
}

#[inline]
fn xform_to_pointfix(xf: &XFORM, x: i32, y: i32) -> Option<(i32, i32)> {
    let dx = (x as f64) * (xf.eM11 as f64) + (y as f64) * (xf.eM21 as f64) + (xf.eDx as f64);
    let dy = (x as f64) * (xf.eM12 as f64) + (y as f64) * (xf.eM22 as f64) + (xf.eDy as f64);
    let fx = (dx * 16.0 + 0.5).floor();
    let fy = (dy * 16.0 + 0.5).floor();
    if !fx.is_finite()
        || !fy.is_finite()
        || fx < i32::MIN as f64
        || fx > i32::MAX as f64
        || fy < i32::MIN as f64
        || fy > i32::MAX as f64
    {
        return None;
    }
    Some((fx as i32, fy as i32))
}

#[inline]
fn pointfix_to_pointl(xf: &XFORM, fx: i32, fy: i32) -> Option<(i32, i32)> {
    let dx = (fx as f64) / 16.0;
    let dy = (fy as f64) / 16.0;
    let lx = (dx * (xf.eM11 as f64) + dy * (xf.eM21 as f64) + (xf.eDx as f64) + 0.5).floor();
    let ly = (dx * (xf.eM12 as f64) + dy * (xf.eM22 as f64) + (xf.eDy as f64) + 0.5).floor();
    if !lx.is_finite()
        || !ly.is_finite()
        || lx < i32::MIN as f64
        || lx > i32::MAX as f64
        || ly < i32::MIN as f64
        || ly > i32::MAX as f64
    {
        return None;
    }
    Some((lx as i32, ly as i32))
}

#[inline]
unsafe fn convert_metafile_rect_fail() -> i32 {
    teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    0
}

/// Converts a logical exclusive-bottom-right rectangle in `hdc` into ordered
/// inclusive-inclusive bounds by shrinking `(right, bottom)` by 1 device pixel
/// (`0x10` in 28.4 `POINTFIX`) and transforming back to logical space
/// (`win32kfull.sys` `0x1c023ab10..0x1c023ad47`).
///
/// Returns `2` if the resulting rectangle is non-empty, `1` if it collapsed
/// after the 1-pixel shrink (`x1 < x0 || y1 < y0`), or `0` with
/// `ERROR_INVALID_PARAMETER` on invalid DC, non-invertible transform, or
/// inaccessible guest memory.
pub unsafe extern "win64" fn NtGdiConvertMetafileRect(hdc: usize, prect: *mut GdiRect) -> i32 {
    if prect.is_null() || !guest::valid(prect as usize, RECTL_BYTES, false) {
        return convert_metafile_rect_fail();
    }
    let mut raw = [0u8; RECTL_BYTES];
    if memory::read_guest_io_bytes(prect.cast::<u8>(), &mut raw).is_err() {
        return convert_metafile_rect_fail();
    }

    let left = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let top = i32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let right = i32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let bottom = i32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);

    let saved = teb::last_error();
    let mut xf_fwd = XFORM {
        eM11: 0.0,
        eM12: 0.0,
        eM21: 0.0,
        eM22: 0.0,
        eDx: 0.0,
        eDy: 0.0,
    };
    let mut xf_inv = xf_fwd;
    let got_fwd = gdi32::GetTransform(hdc, XFORM_WORLD_TO_DEVICE, &mut xf_fwd) != FALSE;
    let got_inv = got_fwd && gdi32::GetTransform(hdc, XFORM_DEVICE_TO_WORLD, &mut xf_inv) != FALSE;
    teb::set_last_error(saved);
    if !got_inv {
        return convert_metafile_rect_fail();
    }

    let Some((mut x0, mut y0)) = xform_to_pointfix(&xf_fwd, left, top) else {
        return convert_metafile_rect_fail();
    };
    let Some((mut x1, mut y1)) = xform_to_pointfix(&xf_fwd, right, bottom) else {
        return convert_metafile_rect_fail();
    };

    if x0 > x1 {
        std::mem::swap(&mut x0, &mut x1);
    }
    if y0 > y1 {
        std::mem::swap(&mut y0, &mut y1);
    }

    let (Some(x1), Some(y1)) = (x1.checked_sub(FIX_ONE_PIXEL), y1.checked_sub(FIX_ONE_PIXEL))
    else {
        return convert_metafile_rect_fail();
    };

    let status = if x1 < x0 || y1 < y0 { 1 } else { 2 };

    let Some((out_left, out_top)) = pointfix_to_pointl(&xf_inv, x0, y0) else {
        return convert_metafile_rect_fail();
    };
    let Some((out_right, out_bottom)) = pointfix_to_pointl(&xf_inv, x1, y1) else {
        return convert_metafile_rect_fail();
    };

    let mut out_raw = [0u8; RECTL_BYTES];
    out_raw[0..4].copy_from_slice(&out_left.to_le_bytes());
    out_raw[4..8].copy_from_slice(&out_top.to_le_bytes());
    out_raw[8..12].copy_from_slice(&out_right.to_le_bytes());
    out_raw[12..16].copy_from_slice(&out_bottom.to_le_bytes());

    if !guest::valid(prect as usize, RECTL_BYTES, true)
        || memory::write_guest_io_bytes(prect.cast::<u8>(), &out_raw).is_err()
    {
        return convert_metafile_rect_fail();
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn cached_dpi_dep_default_gui_font(dpi: i32) -> Option<usize> {
        let slot = plateau_slot(dpi)?;
        let hfont = PLATEAU_FONTS[slot].load(Ordering::Acquire);
        is_live_font(hfont).then_some(hfont)
    }

    unsafe fn make_display_dc() -> usize {
        let driver = wide_z("DISPLAY");
        let dc = gdi32::CreateDCW(driver.as_ptr(), null(), null(), null());
        assert_ne!(dc, 0, "CreateDCW(DISPLAY) must succeed");
        dc
    }

    #[test]
    fn ensure_dpi_dep_default_gui_font_plateau_bounds_metrics_and_idempotency() {
        unsafe {
            teb::set_last_error(0x1122_3344);
            for invalid in [0, -24, 72, 96, 100, 121, 143, 481, 504, i32::MIN, i32::MAX] {
                assert_eq!(NtGdiEnsureDpiDepDefaultGuiFontForPlateau(invalid), 0);
                assert_eq!(cached_dpi_dep_default_gui_font(invalid), None);
                assert_eq!(teb::last_error(), 0x1122_3344);
            }

            let expected = [
                (120, -13i32),
                (144, -16i32),
                (192, -21i32),
                (240, -27i32),
                (480, -53i32),
            ];
            let mut handles = Vec::new();
            for (dpi, exp_height) in expected {
                assert_eq!(NtGdiEnsureDpiDepDefaultGuiFontForPlateau(dpi), 0);
                assert_eq!(teb::last_error(), 0x1122_3344);
                let h1 = cached_dpi_dep_default_gui_font(dpi).expect("plateau font cached");
                assert_eq!(gdi32::GetObjectType(h1), OBJ_FONT);


                // Idempotent repeat call keeps the exact same handle.
                assert_eq!(NtGdiEnsureDpiDepDefaultGuiFontForPlateau(dpi), 0);
                let h2 = cached_dpi_dep_default_gui_font(dpi).expect("plateau font still cached");
                assert_eq!(h1, h2);

                let mut lf = [0u8; LOGFONTW_BYTES];
                assert_eq!(
                    gdi32::GetObjectW(h1, LOGFONTW_BYTES as i32, lf.as_mut_ptr()),
                    LOGFONTW_BYTES as i32
                );
                let height = i32::from_le_bytes([lf[0], lf[1], lf[2], lf[3]]);
                let weight = i32::from_le_bytes([lf[16], lf[17], lf[18], lf[19]]);
                assert_eq!(height, exp_height);
                assert_eq!(weight, DEFAULT_GUI_WEIGHT);
                assert_eq!(lf[20], 0);
                assert_eq!(lf[27], DEFAULT_GUI_PITCH_AND_FAMILY);

                let face_units: Vec<u16> = lf[28..92]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|&u| u != 0)
                    .collect();
                assert_eq!(String::from_utf16_lossy(&face_units), DEFAULT_GUI_FACE);
                handles.push(h1);
            }

            // Distinct plateaus produce distinct font handles.
            for (i, &h) in handles.iter().enumerate() {
                assert!(!handles[..i].contains(&h));
            }


            // Thread DPI awareness hook: unaware -> None, system-aware -> matches window::dpi().
            let saved_ctx = u32_misc::SetThreadDpiAwarenessContext(-1);
            assert_ne!(saved_ctx, 0);
            assert_eq!(default_gui_font_for_current_thread(), None);
            assert_ne!(u32_misc::SetThreadDpiAwarenessContext(-2), 0);
            let sys_dpi = window::dpi() as i32;
            let got = default_gui_font_for_current_thread();
            if plateau_slot(sys_dpi).is_some() {
                assert!(got.is_some());
                assert_eq!(got, cached_dpi_dep_default_gui_font(sys_dpi));
            } else {
                assert_eq!(got, None);
            }
            assert_ne!(u32_misc::SetThreadDpiAwarenessContext(saved_ctx), 0);
        }
    }

    #[test]
    fn gamma_ramp_capability_private_and_applied_composition_and_lifetime() {
        unsafe {
            let mem_dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(mem_dc, 0);
            let stock_font = gdi32::GetStockObject(17);
            let disp_dc = make_display_dc();
            let screen_dc = window::GetDC(null_mut());
            assert_ne!(screen_dc, 0);

            // Capability checks preserve LastError.
            teb::set_last_error(0x2468_1357);
            assert_eq!(NtGdiGetGammaRampCapability(0), FALSE);
            assert_eq!(NtGdiGetGammaRampCapability(0xDEAD_BEEF), FALSE);
            assert_eq!(NtGdiGetGammaRampCapability(stock_font), FALSE);
            assert_eq!(NtGdiGetGammaRampCapability(mem_dc), FALSE);
            assert_eq!(NtGdiGetGammaRampCapability(disp_dc), TRUE);
            assert_eq!(NtGdiGetGammaRampCapability(screen_dc), TRUE);
            assert_eq!(teb::last_error(), 0x2468_1357);
            assert_eq!(window::ReleaseDC(null_mut(), screen_dc), 1);

            // Negative checks for NtGdiGetAppliedDeviceGammaRamp.
            let mut out = [0u16; GAMMA_RAMP_ENTRIES];
            teb::set_last_error(0);
            assert_eq!(NtGdiGetAppliedDeviceGammaRamp(disp_dc, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            teb::set_last_error(0);
            assert_eq!(NtGdiGetAppliedDeviceGammaRamp(0, out.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            teb::set_last_error(0);
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(mem_dc, out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            teb::set_last_error(0);
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(disp_dc, 1usize as *mut u16),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_CANTWRITE);

            // Negative checks for NtGdiSetPrivateDeviceGammaRamp preserve LastError.
            let identity: [u16; 768] = std::array::from_fn(|i| (i as u16) << 8);
            teb::set_last_error(0x55AA_3311);
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(disp_dc, null(), TRUE),
                FALSE
            );
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(disp_dc, 1usize as *const u16, TRUE),
                FALSE
            );
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(0, identity.as_ptr(), TRUE),
                FALSE
            );
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(mem_dc, identity.as_ptr(), TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x55AA_3311);

            // Default applied ramp is identity.
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(disp_dc, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x55AA_3311);
            assert_eq!(out, identity);

            // Set public monotonic ramp via gdi32::SetDeviceGammaRamp (halved brightness).
            let mut pub_ramp = [0u16; GAMMA_RAMP_ENTRIES];
            for ch in 0..3usize {
                for i in 0..256usize {
                    pub_ramp[ch * 256 + i] = ((i / 2) as u16) << 8;
                }
            }
            assert_eq!(gdi32::SetDeviceGammaRamp(disp_dc, pub_ramp.as_ptr()), TRUE);
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(disp_dc, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(out, pub_ramp);

            // Out-of-range private ramp rejected when check_range == TRUE.
            let mut bad_priv = identity;
            bad_priv[0] = 0x8001; // deviation 0x8001 > 0x8000 from 0
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(disp_dc, bad_priv.as_ptr(), TRUE),
                FALSE
            );
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(disp_dc, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(out, pub_ramp);

            // Valid in-range private ramp via unaligned input buffer composes with public ramp.
            let mut priv_ramp = [0u16; GAMMA_RAMP_ENTRIES];
            for ch in 0..3usize {
                let offset = (ch as u16 + 1) * 0x0400;
                for i in 0..256usize {
                    let base = (i as u16) << 8;
                    priv_ramp[ch * 256 + i] = base.saturating_add(offset);
                }
            }
            let mut unaligned_in = vec![0xA5u8; GAMMA_RAMP_BYTES + 2];
            for (idx, &val) in priv_ramp.iter().enumerate() {
                unaligned_in[1 + idx * 2..3 + idx * 2].copy_from_slice(&val.to_le_bytes());
            }
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(
                    disp_dc,
                    unaligned_in.as_ptr().add(1).cast::<u16>(),
                    TRUE
                ),
                TRUE
            );

            let mut unaligned_out = vec![0x5Au8; GAMMA_RAMP_BYTES + 2];
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(
                    disp_dc,
                    unaligned_out.as_mut_ptr().add(1).cast::<u16>()
                ),
                TRUE
            );
            assert_eq!(unaligned_out[0], 0x5A);
            assert_eq!(unaligned_out[GAMMA_RAMP_BYTES + 1], 0x5A);
            let expected_composed = compose_gamma_ramps(&pub_ramp, &priv_ramp);
            for (idx, &exp) in expected_composed.iter().enumerate() {
                let got = u16::from_le_bytes([
                    unaligned_out[1 + idx * 2],
                    unaligned_out[2 + idx * 2],
                ]);
                assert_eq!(got, exp, "composed entry {idx}");
            }

            // check_range == FALSE accepts an inverted ramp.
            let mut inverted = [0u16; GAMMA_RAMP_ENTRIES];
            for ch in 0..3usize {
                for i in 0..256usize {
                    inverted[ch * 256 + i] = 0xFFFFu16 - ((i as u16) << 8);
                }
            }
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(disp_dc, inverted.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(disp_dc, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(out, compose_gamma_ramps(&pub_ramp, &inverted));

            // Identity clears the private ramp so applied returns to public ramp.
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(disp_dc, identity.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(disp_dc, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(out, pub_ramp);

            // Re-install private ramp, retire and delete DC -> all 3 reject deleted DC.
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(disp_dc, priv_ramp.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(gdi32::DeleteDC(disp_dc), TRUE);
            assert_eq!(NtGdiGetGammaRampCapability(disp_dc), FALSE);
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(disp_dc, priv_ramp.as_ptr(), TRUE),
                FALSE
            );
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(disp_dc, out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(gdi32::DeleteDC(mem_dc), TRUE);
        }
    }

    #[test]
    fn convert_metafile_rect_transforms_shrink_ordering_and_errors() {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);

            // Negative parameter checks set ERROR_INVALID_PARAMETER.
            teb::set_last_error(0);
            assert_eq!(NtGdiConvertMetafileRect(dc, null_mut()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            teb::set_last_error(0);
            assert_eq!(NtGdiConvertMetafileRect(dc, 1usize as *mut GdiRect), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let mut r = GdiRect {
                left: 10,
                top: 20,
                right: 30,
                bottom: 50,
            };
            teb::set_last_error(0);
            assert_eq!(NtGdiConvertMetafileRect(0, &mut r), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(r.right, 30);

            // MM_TEXT identity: normal, reversed, 1-pixel, collapsed empty.
            teb::set_last_error(0x7654_3210);
            assert_eq!(NtGdiConvertMetafileRect(dc, &mut r), 2);
            assert_eq!(teb::last_error(), 0x7654_3210);
            assert_eq!(
                r,
                GdiRect {
                    left: 10,
                    top: 20,
                    right: 29,
                    bottom: 49,
                }
            );

            let mut rev = GdiRect {
                left: 30,
                top: 50,
                right: 10,
                bottom: 20,
            };
            assert_eq!(NtGdiConvertMetafileRect(dc, &mut rev), 2);
            assert_eq!(
                rev,
                GdiRect {
                    left: 10,
                    top: 20,
                    right: 29,
                    bottom: 49,
                }
            );

            let mut one_px = GdiRect {
                left: 10,
                top: 20,
                right: 11,
                bottom: 21,
            };
            assert_eq!(NtGdiConvertMetafileRect(dc, &mut one_px), 2);
            assert_eq!(
                one_px,
                GdiRect {
                    left: 10,
                    top: 20,
                    right: 10,
                    bottom: 20,
                }
            );

            let mut empty_w = GdiRect {
                left: 10,
                top: 20,
                right: 10,
                bottom: 50,
            };
            assert_eq!(NtGdiConvertMetafileRect(dc, &mut empty_w), 1);
            assert_eq!(
                empty_w,
                GdiRect {
                    left: 10,
                    top: 20,
                    right: 9,
                    bottom: 49,
                }
            );

            // Unaligned buffer with guard bytes.
            let mut buf = [0xC3u8; RECTL_BYTES + 2];
            buf[1..5].copy_from_slice(&10i32.to_le_bytes());
            buf[5..9].copy_from_slice(&20i32.to_le_bytes());
            buf[9..13].copy_from_slice(&30i32.to_le_bytes());
            buf[13..17].copy_from_slice(&50i32.to_le_bytes());
            assert_eq!(
                NtGdiConvertMetafileRect(dc, buf.as_mut_ptr().add(1).cast::<GdiRect>()),
                2
            );
            assert_eq!(buf[0], 0xC3);
            assert_eq!(buf[RECTL_BYTES + 1], 0xC3);
            assert_eq!(i32::from_le_bytes([buf[9], buf[10], buf[11], buf[12]]), 29);
            assert_eq!(
                i32::from_le_bytes([buf[13], buf[14], buf[15], buf[16]]),
                49
            );

            // MM_ANISOTROPIC 1:2 scale (2 logical units = 1 device pixel).
            const MM_ANISOTROPIC: i32 = 8;
            assert_ne!(gdi32::SetMapMode(dc, MM_ANISOTROPIC), 0);
            assert_eq!(gdi32::SetWindowExtEx(dc, 2, 2, null_mut()), TRUE);
            assert_eq!(gdi32::SetViewportExtEx(dc, 1, 1, null_mut()), TRUE);

            let mut scaled = GdiRect {
                left: 10,
                top: 20,
                right: 30,
                bottom: 50,
            };
            assert_eq!(NtGdiConvertMetafileRect(dc, &mut scaled), 2);
            assert_eq!(
                scaled,
                GdiRect {
                    left: 10,
                    top: 20,
                    right: 28,
                    bottom: 48,
                }
            );

            // Sub-pixel device width (1 logical unit = 0.5 device pixels) collapses to 1.
            let mut sub_px = GdiRect {
                left: 10,
                top: 20,
                right: 11,
                bottom: 50,
            };
            assert_eq!(NtGdiConvertMetafileRect(dc, &mut sub_px), 1);

            // GM_ADVANCED world transform (scale 0.5 + translate) works and preserves LastError.
            const MM_TEXT: i32 = 1;
            const GM_ADVANCED: i32 = 2;
            assert_ne!(gdi32::SetMapMode(dc, MM_TEXT), 0);
            assert_ne!(gdi32::SetGraphicsMode(dc, GM_ADVANCED), 0);
            let xf = XFORM {
                eM11: 0.5,
                eM12: 0.0,
                eM21: 0.0,
                eM22: 0.5,
                eDx: 10.0,
                eDy: 20.0,
            };
            assert_eq!(gdi32::SetWorldTransform(dc, &xf), TRUE);
            let mut wt_rect = GdiRect {
                left: 0,
                top: 0,
                right: 20,
                bottom: 40,
            };
            assert_eq!(NtGdiConvertMetafileRect(dc, &mut wt_rect), 2);
            assert_eq!(
                wt_rect,
                GdiRect {
                    left: 0,
                    top: 0,
                    right: 18,
                    bottom: 38,
                }
            );

            // Deleted DC fails with ERROR_INVALID_PARAMETER.
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            teb::set_last_error(0);
            assert_eq!(NtGdiConvertMetafileRect(dc, &mut wt_rect), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
