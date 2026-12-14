//! Verified retail Win64 `gdiplus.dll` export: `GdipPlayTSClientRecord` (ordinal 630).
//!
//! Static inspection of retail x64 `gdiplus.dll` establishes the Win64 ABI:
//! `GpStatus WINAPI GdipPlayTSClientRecord(HDC hdc, INT actionType, const BYTE *data, UINT dataSize, LPRECT dirtyRect)`.
//!
//! Action codes:
//! - `0`: Query TS client protocol version -> returns `0x271b` (`10011`) when GDI+ is initialized.
//! - `1`: Initialize persistent TS client graphics + EMF+ player session for `hdc` (`GenericError` on invalid `hdc`, idempotent when already active).
//! - `2`: Shut down and clear persistent TS client graphics, object table, and session state (idempotent, returns `Ok`).
//! - `3`: Set TS display color depth from 4-byte `data` (`data[0]`: `8` -> `0x00030803`, `16` -> `0x00021006`, `24` -> `0x00021808`, else `0x0026200a`).
//! - `4`: Set 256-entry 8bpp palette (`dataSize == 0x400`, requires active session and 8bpp depth) converting `[R, G, B, _]` entries to `0xFF000000 | (R << 16) | (G << 8) | B`.
//! - `5`: Play 8-byte-framed EMF+ TS records (`u16 type, u16 flags, u32 size`, payload at `+8` of length `size - 8`).
//!   Switches the target graphics when `hdc` changes while preserving the 64-slot EMF+ object table,
//!   resets TS clip to infinite per call, scans ahead for `EmfPlusSetTSClip` (`0x403a`) and plays
//!   `[pos_403a..]` before `[0..pos_403a]`, supports `EmfPlusSetTSGraphics` (`0x4039`), and optionally
//!   records device-space dirty bounds into `dirtyRect` (`{INT_MAX, INT_MAX, INT_MIN, INT_MIN}` if no pixels were drawn).

use super::*;
use crate::misc::gdi32::{self, GdiRect, RegionData, POINT};

const TS_CLIENT_VERSION: GpStatus = 0x271b; // 10011

const TS_ACTION_GET_VERSION: i32 = 0;
const TS_ACTION_INIT: i32 = 1;
const TS_ACTION_SHUTDOWN: i32 = 2;
const TS_ACTION_SET_COLOR_DEPTH: i32 = 3;
const TS_ACTION_SET_PALETTE: i32 = 4;
const TS_ACTION_PLAY: i32 = 5;

const PIXEL_FORMAT_8BPP_INDEXED: u32 = 0x0003_0803;
const PIXEL_FORMAT_16BPP_RGB565: u32 = 0x0002_1006;
const PIXEL_FORMAT_24BPP_RGB: u32 = 0x0002_1808;
const PIXEL_FORMAT_32BPP_PARGB: u32 = 0x0026_200a;

const EMFPLUS_RECORD_MIN: u16 = 0x4001;
const EMFPLUS_RECORD_MAX: u16 = 0x403a;
const EMFPLUS_OBJECT: u16 = 0x4008;
const EMFPLUS_SET_WORLD_TRANSFORM: u32 = 0x402a;
const EMFPLUS_SET_TS_GRAPHICS: u16 = 0x4039;
const EMFPLUS_SET_TS_CLIP: u16 = 0x403a;

const MAX_TS_OBJECTS: usize = 64;
const MAX_TS_RECORD_BYTES: usize = 64 << 20;
const MAX_TS_COORD: i32 = 0x0040_0000;

const DCB_RESET: u32 = 1;
const DCB_ACCUMULATE: u32 = 2;
const DCB_SET: u32 = DCB_RESET | DCB_ACCUMULATE;
const DCB_ENABLE: u32 = 4;
const DCB_DISABLE: u32 = 8;

struct TsSession {
    hdc: usize,
    graphics: *mut c_void,
    metafile: *mut c_void,
    objects: [Option<Vec<(u16, Vec<u8>)>>; MAX_TS_OBJECTS],
    pending_continued: Option<(usize, Vec<(u16, Vec<u8>)>)>,
    saved_state: Option<state::GraphicsState>,
    palette: Option<Box<[u32; 256]>>,
    ts_palette_translate: Option<(Box<[u8; 256]>, bool)>,
}

// Safety: TsSession is only accessed while holding the process-global TS Mutex,
// and its GDI+ handles are opaque table keys in thread-safe global maps.
unsafe impl Send for TsSession {}

struct TsState {
    pixel_format: u32,
    display_palette: Option<Box<[u32; 256]>>,
    session: Option<TsSession>,
}

impl Default for TsState {
    fn default() -> Self {
        Self {
            pixel_format: PIXEL_FORMAT_32BPP_PARGB,
            display_palette: None,
            session: None,
        }
    }
}

fn ts_state() -> &'static Mutex<TsState> {
    static STATE: OnceLock<Mutex<TsState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(TsState::default()))
}

fn dispose_session(session: TsSession) {
    if !is_initialized() {
        return;
    }
    unsafe {
        if !session.graphics.is_null() {
            let _ = GdipDeleteGraphics(session.graphics);
        }
        if !session.metafile.is_null() {
            let _ = GdipDisposeImage(session.metafile);
        }
    }
}

/// Clears persistent TS client state on `GdiplusShutdown`.
pub(super) fn clear() {
    let mut state = ts_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(session) = state.session.take() {
        dispose_session(session);
    }
    state.display_palette = None;
    state.pixel_format = PIXEL_FORMAT_32BPP_PARGB;
}

fn reconcile_shutdown(state: &mut TsState) {
    if let Some(ref session) = state.session {
        // If GdiplusShutdown cleared the global metafile table without calling
        // `retail::clear()`, drop stale handles and reset display state cleanly.
        if session.metafile.is_null() || metafile::get(session.metafile).is_none() {
            state.session = None;
            state.display_palette = None;
            state.pixel_format = PIXEL_FORMAT_32BPP_PARGB;
            return;
        }
        if !session.graphics.is_null() && get_graphics(session.graphics).is_none() {
            if let Some(ref mut s) = state.session {
                s.graphics = std::ptr::null_mut();
            }
        }
    }
}

fn minimal_emf_bytes() -> [u8; 128] {
    let mut buf = [0u8; 128];
    let put = |b: &mut [u8; 128], off: usize, v: u32| {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    };
    // EMR_HEADER (108 bytes, 96 DPI: 960 px / 254 mm * 25.4 = 96.0)
    put(&mut buf, 0, metafile::EMR_HEADER);
    put(&mut buf, 4, 108);
    put(&mut buf, 16, 100); // rclBounds.right
    put(&mut buf, 20, 100); // rclBounds.bottom
    put(&mut buf, 32, 2540); // rclFrame.right
    put(&mut buf, 36, 2540); // rclFrame.bottom
    put(&mut buf, 40, 0x464d_4520); // ENHMETA_SIGNATURE (" EMF")
    put(&mut buf, 44, 0x0001_0000); // nVersion
    put(&mut buf, 48, 128); // nBytes
    put(&mut buf, 52, 2); // nRecords (EMR_HEADER + EMR_EOF)
    put(&mut buf, 56, 1); // nHandles
    put(&mut buf, 72, 960); // szlDevice.cx
    put(&mut buf, 76, 960); // szlDevice.cy
    put(&mut buf, 80, 254); // szlMillimeters.cx
    put(&mut buf, 84, 254); // szlMillimeters.cy
                            // EMR_EOF (20 bytes)
    put(&mut buf, 108, metafile::EMR_EOF);
    put(&mut buf, 112, 20);
    put(&mut buf, 116, 0);
    put(&mut buf, 120, 16);
    put(&mut buf, 124, 20);
    buf
}

fn create_ts_metafile() -> Result<*mut c_void, GpStatus> {
    let bytes = minimal_emf_bytes();
    let hemf = unsafe { gdi32::SetEnhMetaFileBits(bytes.len() as u32, bytes.as_ptr()) };
    if hemf == 0 {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let mut mf = std::ptr::null_mut();
    let status = unsafe { GdipCreateMetafileFromEmf(hemf, 1, &mut mf) };
    if status != STATUS_OK || mf.is_null() {
        unsafe {
            gdi32::DeleteEnhMetaFile(hemf);
        }
        return Err(if status == STATUS_OK {
            STATUS_OUT_OF_MEMORY
        } else {
            status
        });
    }
    Ok(mf)
}

fn create_hdc_graphics(hdc: usize) -> Result<*mut c_void, GpStatus> {
    let mut graphics = std::ptr::null_mut();
    let status = unsafe { device::from_dc(hdc, None, &mut graphics) };
    if status != STATUS_OK || graphics.is_null() {
        return Err(if status == STATUS_OK {
            STATUS_GENERIC_ERROR
        } else {
            status
        });
    }
    Ok(graphics)
}

fn action_init(state: &mut TsState, hdc: usize) -> GpStatus {
    reconcile_shutdown(state);
    if let Some(ref mut session) = state.session {
        if !session.graphics.is_null() && get_graphics(session.graphics).is_some() {
            return STATUS_OK;
        }
        let Ok(graphics) = create_hdc_graphics(hdc) else {
            return STATUS_GENERIC_ERROR;
        };
        session.hdc = hdc;
        session.graphics = graphics;
        session.saved_state = None;
        if (state.pixel_format & 0xff00) <= 0x0800 && session.palette.is_none() {
            session.palette = state.display_palette.clone();
        }
        return STATUS_OK;
    }

    let Ok(graphics) = create_hdc_graphics(hdc) else {
        return STATUS_GENERIC_ERROR;
    };
    let Ok(metafile) = create_ts_metafile() else {
        unsafe {
            let _ = GdipDeleteGraphics(graphics);
        }
        return STATUS_GENERIC_ERROR;
    };
    let palette = if (state.pixel_format & 0xff00) <= 0x0800 {
        state.display_palette.clone()
    } else {
        None
    };
    state.session = Some(TsSession {
        hdc,
        graphics,
        metafile,
        objects: std::array::from_fn(|_| None),
        pending_continued: None,
        saved_state: None,
        palette,
        ts_palette_translate: None,
    });
    STATUS_OK
}

fn action_shutdown(state: &mut TsState) -> GpStatus {
    reconcile_shutdown(state);
    if let Some(session) = state.session.take() {
        dispose_session(session);
    }
    STATUS_OK
}

fn action_set_color_depth(state: &mut TsState, data: *const u8, data_size: u32) -> GpStatus {
    reconcile_shutdown(state);
    if data_size != 4 || !guest_buffer(data, 4, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let bpp = unsafe { data.read_unaligned() };
    state.pixel_format = match bpp {
        8 => PIXEL_FORMAT_8BPP_INDEXED,
        16 => PIXEL_FORMAT_16BPP_RGB565,
        24 => PIXEL_FORMAT_24BPP_RGB,
        _ => PIXEL_FORMAT_32BPP_PARGB,
    };
    STATUS_OK
}

fn action_set_palette(state: &mut TsState, data: *const u8, data_size: u32) -> GpStatus {
    reconcile_shutdown(state);
    if data_size != 0x400 || state.pixel_format != PIXEL_FORMAT_8BPP_INDEXED {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(ref mut session) = state.session else {
        return STATUS_INVALID_PARAMETER;
    };
    if session.graphics.is_null() || get_graphics(session.graphics).is_none() {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest_buffer(data, 0x400, false) {
        return STATUS_INVALID_PARAMETER;
    }

    let mut entries = Box::new([0u32; 256]);
    for (i, slot) in entries.iter_mut().enumerate() {
        let base = i * 4;
        let r = unsafe { data.add(base).read_unaligned() };
        let g = unsafe { data.add(base + 1).read_unaligned() };
        let b = unsafe { data.add(base + 2).read_unaligned() };
        *slot = 0xFF00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
    }
    state.display_palette = Some(entries.clone());
    session.palette = Some(entries);
    STATUS_OK
}

/// Reads a single 7-bit (`MSB = 1`) or big-endian 15-bit (`MSB = 0`) signed delta
/// used by `EmfPlusSetTSClip` (`0x403a`) when the compressed flag (`0x8000`) is set.
fn read_ts_compressed_i16(
    data: &[u8],
    pos: &mut usize,
    extra_remaining: &mut usize,
) -> Option<i16> {
    let b0 = *data.get(*pos)?;
    if (b0 & 0x80) != 0 {
        *pos += 1;
        let signed7 = ((b0 as i8) << 1) >> 1;
        Some(i16::from(signed7))
    } else {
        if *extra_remaining == 0 {
            return None;
        }
        *extra_remaining -= 1;
        let b1 = *data.get(*pos + 1)?;
        *pos += 2;
        let raw = (u16::from(b0) << 8) | u16::from(b1);
        let signed15 = ((raw as i16) << 1) >> 1;
        Some(signed15)
    }
}

fn decode_ts_clip_region(flags: u16, payload: &[u8]) -> Option<RegionData> {
    let compressed = (flags & 0x8000) != 0;
    let num_rects = (flags & 0x7fff) as usize;
    if num_rects == 0 {
        return Some(RegionData::empty());
    }

    let mut region = RegionData::empty();
    if !compressed {
        let needed = num_rects.checked_mul(16)?;
        if payload.len() < needed {
            return None;
        }
        for i in 0..num_rects {
            let off = i * 16;
            let left = i32::from_le_bytes(payload[off..off + 4].try_into().ok()?);
            let top = i32::from_le_bytes(payload[off + 4..off + 8].try_into().ok()?);
            let right = i32::from_le_bytes(payload[off + 8..off + 12].try_into().ok()?);
            let bottom = i32::from_le_bytes(payload[off + 12..off + 16].try_into().ok()?);
            if left < right && top < bottom {
                let rect_rgn = RegionData::from_rect(left, top, right, bottom);
                region = RegionData::union(&region, &rect_rgn)?;
            }
        }
        return Some(region);
    }

    let min_bytes = num_rects.checked_mul(4)?;
    if payload.len() < min_bytes {
        return None;
    }
    let mut pos = 0usize;
    let mut extra = payload.len() - min_bytes;
    let mut prev_left: i16 = 0;
    let mut prev_right: i16 = 0;
    let mut prev_bottom: i16 = 0;
    for _ in 0..num_rects {
        let d_left = read_ts_compressed_i16(payload, &mut pos, &mut extra)?;
        let d_top = read_ts_compressed_i16(payload, &mut pos, &mut extra)?;
        let d_right = read_ts_compressed_i16(payload, &mut pos, &mut extra)?;
        let d_bottom = read_ts_compressed_i16(payload, &mut pos, &mut extra)?;
        let left = prev_left.wrapping_add(d_left);
        let top = prev_bottom.wrapping_add(d_top);
        let right = prev_right.wrapping_add(d_right);
        let bottom = top.wrapping_add(d_bottom);
        prev_left = left;
        prev_right = right;
        prev_bottom = bottom;
        let (l, t, r, b) = (
            i32::from(left),
            i32::from(top),
            i32::from(right),
            i32::from(bottom),
        );
        if l < r && t < b {
            let rect_rgn = RegionData::from_rect(l, t, r, b);
            region = RegionData::union(&region, &rect_rgn)?;
        }
    }
    Some(region)
}

fn apply_ts_graphics_record(
    session: &mut TsSession,
    entry: &Arc<Mutex<GpGraphicsObj>>,
    payload: &[u8],
) -> bool {
    if payload.len() < 40 {
        return false;
    }
    let palette_flags = u32::from_le_bytes(payload[0..4].try_into().unwrap());
    let has_palette_table = (palette_flags & 1) != 0;
    if has_palette_table && payload.len() < 296 {
        return false;
    }
    let mut matrix = [0.0f32; 6];
    for (i, slot) in matrix.iter_mut().enumerate() {
        let off = 16 + i * 4;
        let v = f32::from_le_bytes(payload[off..off + 4].try_into().unwrap());
        if !v.is_finite() {
            return false;
        }
        *slot = v;
    }

    let smoothing_mode = i32::from(payload[4]);
    let text_hint = u32::from(payload[5]);
    let compositing_mode = u32::from(payload[6]);
    let quality = i32::from(payload[7]);
    let origin_x = i32::from(i16::from_le_bytes([payload[8], payload[9]]));
    let origin_y = i32::from(i16::from_le_bytes([payload[10], payload[11]]));
    let text_contrast = u32::from(u16::from_le_bytes([payload[12], payload[13]]));
    let interpolation_mode = i32::from(payload[14]);
    let pixel_offset = i32::from(payload[15]);

    {
        let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
        g.smoothing_mode = smoothing_mode;
        g.text_hint = text_hint;
        g.compositing_mode = compositing_mode;
        g.quality = quality;
        g.origin = (origin_x, origin_y);
        g.text_contrast = text_contrast;
        g.interpolation_mode = interpolation_mode;
        g.pixel_offset = pixel_offset;
    }
    if playback::play(
        session.metafile,
        EMFPLUS_SET_WORLD_TRANSFORM,
        0,
        &payload[16..40],
    ) != STATUS_OK
    {
        return false;
    }

    if has_palette_table {
        let use_halftone = (palette_flags & 2) != 0;
        if let Some((buf, halftone)) = &mut session.ts_palette_translate {
            buf.copy_from_slice(&payload[40..296]);
            *halftone = use_halftone;
        } else {
            let mut arr = [0u8; 256];
            arr.copy_from_slice(&payload[40..296]);
            session.ts_palette_translate = Some((Box::new(arr), use_halftone));
        }
    }
    true
}

fn encode_matrix_bytes(m: &[f32; 6]) -> [u8; 24] {
    let mut bytes = [0u8; 24];
    for (i, v) in m.iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    bytes
}

struct ParsedRecord<'a> {
    ty: u16,
    flags: u16,
    payload: &'a [u8],
}

/// Parses 8-byte-framed TS EMF+ records (`u16 type, u16 flags, u32 size`).
/// Matches retail `0x18009f1c0`: returns `Err(InvalidParameter)` if the buffer is
/// smaller than 8 bytes, any record has `size < 8`, or any record extends past
/// `slice.len()`. Trailing `< 8` bytes after at least one valid record stop the loop.
fn parse_ts_records<'a>(slice: &'a [u8]) -> Result<Vec<ParsedRecord<'a>>, GpStatus> {
    if slice.len() < 8 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let limit = slice.len() - 8;
    let mut records = Vec::new();
    let mut offset = 0usize;
    loop {
        let ty = u16::from_le_bytes([slice[offset], slice[offset + 1]]);
        let flags = u16::from_le_bytes([slice[offset + 2], slice[offset + 3]]);
        let size = u32::from_le_bytes(slice[offset + 4..offset + 8].try_into().unwrap()) as usize;
        if size < 8 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let end = offset.checked_add(size).ok_or(STATUS_INVALID_PARAMETER)?;
        if end > slice.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if records.len() >= 65536 {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        records.push(ParsedRecord {
            ty,
            flags,
            payload: &slice[offset + 8..end],
        });
        offset = end;
        if offset > limit {
            break;
        }
    }
    Ok(records)
}

/// Scans `[0..buf.len()]` for the first `EmfPlusSetTSClip` (`0x403a`) record,
/// validating record framing along the prefix.
fn find_ts_clip_split(buf: &[u8]) -> Result<Option<usize>, GpStatus> {
    if buf.len() < 8 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut offset = 0usize;
    while offset + 8 <= buf.len() {
        let ty = u16::from_le_bytes([buf[offset], buf[offset + 1]]);
        if ty == EMFPLUS_SET_TS_CLIP {
            return Ok(Some(offset));
        }
        let size = u32::from_le_bytes(buf[offset + 4..offset + 8].try_into().unwrap()) as usize;
        if size < 8 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let next = offset.checked_add(size).ok_or(STATUS_INVALID_PARAMETER)?;
        if next > buf.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        offset = next;
    }
    Ok(None)
}

struct BoundsGuard {
    hdc: usize,
    active: bool,
    prev_flags: u32,
    saved_status: u32,
    saved_rect: GdiRect,
}

impl BoundsGuard {
    unsafe fn start(hdc: usize) -> Self {
        let mut saved_rect = GdiRect::default();
        let saved_status = gdi32::GetBoundsRect(hdc, &mut saved_rect, 0);
        let prev_flags = gdi32::SetBoundsRect(hdc, std::ptr::null(), DCB_ENABLE | DCB_RESET);
        Self {
            hdc,
            active: prev_flags != 0,
            prev_flags,
            saved_status,
            saved_rect,
        }
    }

    unsafe fn finish(mut self) -> GdiRect {
        let mut out = GdiRect {
            left: i32::MAX,
            top: i32::MAX,
            right: i32::MIN,
            bottom: i32::MIN,
        };
        if self.active {
            let mut raw = GdiRect::default();
            let got = gdi32::GetBoundsRect(self.hdc, &mut raw, 0);
            if got & DCB_SET == DCB_SET {
                let mut pts = [
                    POINT {
                        x: raw.left,
                        y: raw.top,
                    },
                    POINT {
                        x: raw.right,
                        y: raw.bottom,
                    },
                ];
                if gdi32::LPtoDP(self.hdc, pts.as_mut_ptr(), 2) != 0 {
                    out = GdiRect {
                        left: pts[0].x.min(pts[1].x),
                        top: pts[0].y.min(pts[1].y),
                        right: pts[0].x.max(pts[1].x),
                        bottom: pts[0].y.max(pts[1].y),
                    };
                } else {
                    out = raw;
                }
            }
            self.restore();
        }
        out
    }

    unsafe fn restore(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let mode = self.prev_flags & (DCB_ENABLE | DCB_DISABLE);
        if self.saved_status & DCB_SET == DCB_SET {
            gdi32::SetBoundsRect(self.hdc, &self.saved_rect, DCB_SET | mode);
        } else {
            gdi32::SetBoundsRect(self.hdc, std::ptr::null(), DCB_RESET | mode);
        }
    }
}

impl Drop for BoundsGuard {
    fn drop(&mut self) {
        unsafe {
            self.restore();
        }
    }
}

fn play_record_slice(
    session: &mut TsSession,
    entry: &Arc<Mutex<GpGraphicsObj>>,
    records: &[ParsedRecord<'_>],
    ts_clip: &mut Option<Arc<RegionData>>,
    record_bounds: bool,
) -> Result<Option<GdiRect>, GpStatus> {
    let (bl, bt, br, bb) = {
        let g = entry.lock().unwrap_or_else(|e| e.into_inner());
        target_bounds(&g.target)
    };
    let clamped_l = bl.clamp(-MAX_TS_COORD, MAX_TS_COORD);
    let clamped_t = bt.clamp(-MAX_TS_COORD, MAX_TS_COORD);
    let clamped_r = br.clamp(-MAX_TS_COORD, MAX_TS_COORD);
    let clamped_b = bb.clamp(-MAX_TS_COORD, MAX_TS_COORD);
    let empty_target = clamped_r <= clamped_l || clamped_b <= clamped_t;

    let (source, dest, target_area) = if empty_target {
        (
            GpRectF {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
            [
                GpPointF { x: 0.0, y: 0.0 },
                GpPointF { x: 1.0, y: 0.0 },
                GpPointF { x: 0.0, y: 1.0 },
            ],
            Arc::new(RegionData::empty()),
        )
    } else {
        (
            GpRectF {
                x: clamped_l as f32,
                y: clamped_t as f32,
                width: (clamped_r - clamped_l) as f32,
                height: (clamped_b - clamped_t) as f32,
            },
            [
                GpPointF {
                    x: clamped_l as f32,
                    y: clamped_t as f32,
                },
                GpPointF {
                    x: clamped_r as f32,
                    y: clamped_t as f32,
                },
                GpPointF {
                    x: clamped_l as f32,
                    y: clamped_b as f32,
                },
            ],
            Arc::new(RegionData::from_rect(
                clamped_l, clamped_t, clamped_r, clamped_b,
            )),
        )
    };

    // Establish initial clip before `playback::enumerate`, so `base_clip` enforces
    // the active TS clip (even across inner `EmfPlusResetClip` records).
    {
        let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
        g.clip = if empty_target {
            Some(Arc::new(RegionData::empty()))
        } else {
            ts_clip.clone()
        };
    }

    let mut dirty_out: Option<GdiRect> = None;
    let graphics = session.graphics;
    let metafile = session.metafile;
    let hdc = session.hdc;

    let status = playback::enumerate(graphics, metafile, source, dest, std::ptr::null(), || {
        // Restore persistent non-clip graphics state from prior TS calls on this HDC.
        if let Some(ref saved) = session.saved_state {
            {
                let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
                g.smoothing_mode = saved.smoothing_mode;
                g.interpolation_mode = saved.interpolation_mode;
                g.compositing_mode = saved.compositing_mode;
                g.pixel_offset = saved.pixel_offset;
                g.quality = saved.quality;
                g.origin = saved.origin;
                g.text_contrast = saved.text_contrast;
                g.text_hint = saved.text_hint;
            }
            if saved.world_transform != MATRIX_IDENTITY {
                let bytes = encode_matrix_bytes(&saved.world_transform);
                let status = playback::play(metafile, EMFPLUS_SET_WORLD_TRANSFORM, 0, &bytes);
                if status != STATUS_OK {
                    return status;
                }
            }
        }

        // Restore persistent 64-slot EMF+ object table (and any in-flight continued object).
        for slot in &session.objects {
            if let Some(chunks) = slot {
                for (flags, payload) in chunks {
                    let status = playback::play(
                        metafile,
                        u32::from(EMFPLUS_OBJECT),
                        u32::from(*flags),
                        payload,
                    );
                    if status != STATUS_OK {
                        return status;
                    }
                }
            }
        }
        if let Some((_, ref chunks)) = session.pending_continued {
            for (flags, payload) in chunks {
                let status = playback::play(
                    metafile,
                    u32::from(EMFPLUS_OBJECT),
                    u32::from(*flags),
                    payload,
                );
                if status != STATUS_OK {
                    return status;
                }
            }
        }

        // Start dirty-rect bounds tracking AFTER restoring cached state and objects.
        let bounds_guard = if record_bounds {
            Some(unsafe { BoundsGuard::start(hdc) })
        } else {
            None
        };

        for rec in records {
            if rec.ty < EMFPLUS_RECORD_MIN || rec.ty > EMFPLUS_RECORD_MAX {
                return STATUS_NOT_IMPLEMENTED;
            }
            match rec.ty {
                EMFPLUS_SET_TS_CLIP => {
                    session.pending_continued = None;
                    if let Some(region) = decode_ts_clip_region(rec.flags, rec.payload) {
                        let clip_arc = Arc::new(region);
                        let combined = RegionData::intersect(&target_area, &clip_arc)
                            .map(Arc::new)
                            .unwrap_or_else(|| Arc::new(RegionData::empty()));
                        *ts_clip = Some(clip_arc);
                        let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
                        g.clip = Some(combined);
                    } else {
                        return STATUS_INVALID_PARAMETER;
                    }
                }
                EMFPLUS_SET_TS_GRAPHICS => {
                    session.pending_continued = None;
                    if !apply_ts_graphics_record(session, entry, rec.payload) {
                        return STATUS_INVALID_PARAMETER;
                    }
                }
                EMFPLUS_OBJECT => {
                    let st = playback::play(
                        metafile,
                        u32::from(EMFPLUS_OBJECT),
                        u32::from(rec.flags),
                        rec.payload,
                    );
                    let id = (rec.flags & 0x00ff) as usize;
                    if st != STATUS_OK {
                        session.pending_continued = None;
                        return st;
                    }
                    if id < MAX_TS_OBJECTS {
                        let is_continued = (rec.flags & 0x8000) != 0;
                        if is_continued {
                            match &mut session.pending_continued {
                                Some((pending_id, chunks)) if *pending_id == id => {
                                    chunks.push((rec.flags, rec.payload.to_vec()));
                                }
                                slot => {
                                    *slot = Some((id, vec![(rec.flags, rec.payload.to_vec())]));
                                }
                            }
                        } else {
                            let mut chunks = match session.pending_continued.take() {
                                Some((pending_id, existing)) if pending_id == id => existing,
                                _ => Vec::new(),
                            };
                            chunks.push((rec.flags, rec.payload.to_vec()));
                            session.objects[id] = Some(chunks);
                        }
                    } else {
                        session.pending_continued = None;
                        return STATUS_INVALID_PARAMETER;
                    }
                }
                _ => {
                    session.pending_continued = None;
                    let status = playback::play(
                        metafile,
                        u32::from(rec.ty),
                        u32::from(rec.flags),
                        rec.payload,
                    );
                    if status != STATUS_OK {
                        return status;
                    }
                }
            }
        }

        if let Some(guard) = bounds_guard {
            dirty_out = Some(unsafe { guard.finish() });
        }

        // Snapshot updated graphics state before `playback::enumerate`'s Restore guard drops.
        let mut next_state = entry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .clone();
        next_state.clip = None;
        session.saved_state = Some(next_state);
        STATUS_OK
    });

    if status != STATUS_OK {
        return Err(status);
    }
    Ok(dirty_out)
}

fn action_play(
    state: &mut TsState,
    hdc: usize,
    data: *const u8,
    data_size: u32,
    dirty_rect: *mut GdiRect,
) -> GpStatus {
    reconcile_shutdown(state);
    let len = data_size as usize;
    if data.is_null() || len == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if len > MAX_TS_RECORD_BYTES {
        return STATUS_OUT_OF_MEMORY;
    }
    if !guest_buffer(data, len, false) {
        return STATUS_INVALID_PARAMETER;
    }

    let Some(ref mut session) = state.session else {
        return STATUS_INVALID_PARAMETER;
    };
    if session.graphics.is_null() || get_graphics(session.graphics).is_none() {
        return STATUS_INVALID_PARAMETER;
    }

    // Copy guest buffer up front so guest scan0 aliasing cannot mutate records mid-playback.
    let mut owned = Vec::new();
    if owned.try_reserve_exact(len).is_err() {
        return STATUS_OUT_OF_MEMORY;
    }
    unsafe {
        owned.extend_from_slice(std::slice::from_raw_parts(data, len));
    }

    // Switch target graphics if `hdc` changed, preserving the persistent 64-slot object table.
    if session.hdc != hdc {
        let old = std::mem::replace(&mut session.graphics, std::ptr::null_mut());
        unsafe {
            let _ = GdipDeleteGraphics(old);
        }
        session.saved_state = None;
        match create_hdc_graphics(hdc) {
            Ok(new_graphics) => {
                session.hdc = hdc;
                session.graphics = new_graphics;
                if (state.pixel_format & 0xff00) <= 0x0800 && session.palette.is_none() {
                    session.palette = state.display_palette.clone();
                }
            }
            Err(_) => {
                // Retail `0x18007bddc..0x18007beb8`: leaves graphics NULL and returns OutOfMemory.
                session.hdc = 0;
                return STATUS_OUT_OF_MEMORY;
            }
        }
    } else if !matches!(unsafe { gdi32::GetObjectType(hdc) }, 3 | 10) {
        return STATUS_INVALID_PARAMETER;
    }

    let Some(entry) = get_graphics(session.graphics) else {
        return STATUS_INVALID_PARAMETER;
    };

    // Retail `0x18007be7d..0x18007be90`: reset TS clip regions to infinite on every play call.
    let mut ts_clip: Option<Arc<RegionData>> = None;
    {
        let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
        g.clip = None;
    }

    let split = match find_ts_clip_split(&owned) {
        Ok(split) => split,
        Err(e) => return e,
    };

    let (tail_slice, head_slice): (Option<&[u8]>, &[u8]) = match split {
        Some(pos) => (Some(&owned[pos..]), &owned[..pos]),
        None => (None, &owned[..]),
    };

    // Validate `dirty_rect` before mutating pixels when a head pass will write it.
    let want_dirty = !head_slice.is_empty() && !dirty_rect.is_null();
    if want_dirty && !guest_buffer(dirty_rect, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }

    // Pass 1: if `EmfPlusSetTSClip` (`0x403a`) was found, play `[pos_403a..]` first
    // without dirty-rect recording so the clip takes effect for `[0..pos_403a]`.
    if let Some(tail) = tail_slice {
        let tail_records = match parse_ts_records(tail) {
            Ok(r) => r,
            Err(e) => return e,
        };
        if let Some(first) = tail_records.first() {
            if first.ty == EMFPLUS_SET_TS_CLIP {
                if let Some(region) = decode_ts_clip_region(first.flags, first.payload) {
                    ts_clip = Some(Arc::new(region));
                } else {
                    return STATUS_INVALID_PARAMETER;
                }
            }
        }
        let tail_rest = if tail_records
            .first()
            .is_some_and(|r| r.ty == EMFPLUS_SET_TS_CLIP)
        {
            &tail_records[1..]
        } else {
            &tail_records[..]
        };
        if !tail_rest.is_empty() {
            if let Err(e) = play_record_slice(session, &entry, tail_rest, &mut ts_clip, false) {
                return e;
            }
        }
    }

    if head_slice.is_empty() {
        return STATUS_OK;
    }

    let head_records = match parse_ts_records(head_slice) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let dirty = match play_record_slice(session, &entry, &head_records, &mut ts_clip, want_dirty) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let (true, Some(rect)) = (want_dirty, dirty) {
        unsafe {
            dirty_rect.write_unaligned(rect);
        }
    }
    STATUS_OK
}

/// `GpStatus WINAPI GdipPlayTSClientRecord(HDC hdc, INT actionType, const BYTE *data, UINT dataSize, LPRECT dirtyRect)`.
pub unsafe extern "win64" fn GdipPlayTSClientRecord(
    hdc: usize,
    action_type: i32,
    data: *const u8,
    data_size: u32,
    dirty_rect: *mut GdiRect,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if action_type == TS_ACTION_GET_VERSION {
        return TS_CLIENT_VERSION;
    }

    let mut state = ts_state().lock().unwrap_or_else(|e| e.into_inner());
    match action_type {
        TS_ACTION_INIT => action_init(&mut state, hdc),
        TS_ACTION_SHUTDOWN => action_shutdown(&mut state),
        TS_ACTION_SET_COLOR_DEPTH => action_set_color_depth(&mut state, data, data_size),
        TS_ACTION_SET_PALETTE => action_set_palette(&mut state, data, data_size),
        TS_ACTION_PLAY => action_play(&mut state, hdc, data, data_size, dirty_rect),
        _ => STATUS_INVALID_PARAMETER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    struct TestDc {
        hdc: usize,
        bmp: usize,
    }

    impl TestDc {
        fn new(width: i32, height: i32) -> Self {
            unsafe {
                let mut hdr = [0u8; 40];
                hdr[0..4].copy_from_slice(&40u32.to_le_bytes());
                hdr[4..8].copy_from_slice(&width.to_le_bytes());
                hdr[8..12].copy_from_slice(&(-height).to_le_bytes());
                hdr[12..14].copy_from_slice(&1u16.to_le_bytes());
                hdr[14..16].copy_from_slice(&32u16.to_le_bytes());
                let mut bits = null_mut();
                let bmp = gdi32::CreateDIBSection(0, hdr.as_ptr(), 0, &mut bits, null_mut(), 0);
                assert_ne!(bmp, 0);
                let hdc = gdi32::CreateCompatibleDC(0);
                assert_ne!(hdc, 0);
                assert_ne!(gdi32::SelectObject(hdc, bmp), 0);
                Self { hdc, bmp }
            }
        }

        fn pixel(&self, x: i32, y: i32) -> u32 {
            unsafe { gdi32::GetPixel(self.hdc, x, y) }
        }
    }

    impl Drop for TestDc {
        fn drop(&mut self) {
            unsafe {
                gdi32::DeleteDC(self.hdc);
                gdi32::DeleteObject(self.bmp);
            }
        }
    }

    fn startup() -> usize {
        let input = [1usize, 0, 0];
        let mut token = 0usize;
        let st = unsafe { GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()) };
        assert_eq!(st, STATUS_OK);
        token
    }

    fn push_ts_record(buf: &mut Vec<u8>, ty: u16, flags: u16, payload: &[u8]) {
        let size = (8 + payload.len()) as u32;
        buf.extend_from_slice(&ty.to_le_bytes());
        buf.extend_from_slice(&flags.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(payload);
    }

    fn solid_brush_record(buf: &mut Vec<u8>, slot: u8, argb: u32) {
        let mut payload = Vec::with_capacity(12);
        payload.extend_from_slice(&0xdbc0_1002u32.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes()); // BrushTypeSolidColor
        payload.extend_from_slice(&argb.to_le_bytes());
        push_ts_record(buf, EMFPLUS_OBJECT, 0x0100 | u16::from(slot), &payload);
    }

    fn fill_rect_inline_short(buf: &mut Vec<u8>, argb: u32, x: i16, y: i16, w: i16, h: i16) {
        let mut payload = Vec::with_capacity(16);
        payload.extend_from_slice(&argb.to_le_bytes());
        payload.extend_from_slice(&1u32.to_le_bytes());
        payload.extend_from_slice(&x.to_le_bytes());
        payload.extend_from_slice(&y.to_le_bytes());
        payload.extend_from_slice(&w.to_le_bytes());
        payload.extend_from_slice(&h.to_le_bytes());
        push_ts_record(buf, 0x400a, 0xc000, &payload);
    }

    fn fill_rect_slot_short(buf: &mut Vec<u8>, slot: u32, x: i16, y: i16, w: i16, h: i16) {
        let mut payload = Vec::with_capacity(16);
        payload.extend_from_slice(&slot.to_le_bytes());
        payload.extend_from_slice(&1u32.to_le_bytes());
        payload.extend_from_slice(&x.to_le_bytes());
        payload.extend_from_slice(&y.to_le_bytes());
        payload.extend_from_slice(&w.to_le_bytes());
        payload.extend_from_slice(&h.to_le_bytes());
        push_ts_record(buf, 0x400a, 0x4000, &payload);
    }

    fn encode_ts_compressed_i16(out: &mut Vec<u8>, value: i16) {
        if (-64..=63).contains(&value) {
            out.push(0x80 | ((value as u8) & 0x7f));
        } else {
            let v = (value as u16) & 0x7fff;
            out.push((v >> 8) as u8);
            out.push((v & 0xff) as u8);
        }
    }

    fn ts_clip_uncompressed(buf: &mut Vec<u8>, rects: &[(i32, i32, i32, i32)]) {
        let mut payload = Vec::with_capacity(rects.len() * 16);
        for &(l, t, r, b) in rects {
            payload.extend_from_slice(&l.to_le_bytes());
            payload.extend_from_slice(&t.to_le_bytes());
            payload.extend_from_slice(&r.to_le_bytes());
            payload.extend_from_slice(&b.to_le_bytes());
        }
        push_ts_record(buf, EMFPLUS_SET_TS_CLIP, rects.len() as u16, &payload);
    }

    fn ts_clip_compressed(buf: &mut Vec<u8>, rects: &[(i16, i16, i16, i16)]) {
        let mut payload = Vec::new();
        let (mut pl, mut pr, mut pb) = (0i16, 0i16, 0i16);
        for &(l, t, r, b) in rects {
            encode_ts_compressed_i16(&mut payload, l.wrapping_sub(pl));
            encode_ts_compressed_i16(&mut payload, t.wrapping_sub(pb));
            encode_ts_compressed_i16(&mut payload, r.wrapping_sub(pr));
            encode_ts_compressed_i16(&mut payload, b.wrapping_sub(t));
            pl = l;
            pr = r;
            pb = b;
        }
        push_ts_record(
            buf,
            EMFPLUS_SET_TS_CLIP,
            0x8000 | (rects.len() as u16),
            &payload,
        );
    }

    fn ts_graphics_record(
        buf: &mut Vec<u8>,
        compositing_mode: u8,
        dx: f32,
        dy: f32,
        palette_table: Option<&[u8; 256]>,
    ) {
        let mut payload = vec![0u8; if palette_table.is_some() { 296 } else { 40 }];
        let pflags: u32 = if palette_table.is_some() { 3 } else { 0 };
        payload[0..4].copy_from_slice(&pflags.to_le_bytes());
        payload[4] = 4; // SmoothingModeAntiAlias
        payload[5] = 3; // TextRenderingHintSingleBitPerPixelGridFit
        payload[6] = compositing_mode;
        payload[7] = 2; // CompositingQualityHighQuality
        payload[8..10].copy_from_slice(&(-3i16).to_le_bytes());
        payload[10..12].copy_from_slice(&5i16.to_le_bytes());
        payload[12..14].copy_from_slice(&7u16.to_le_bytes());
        payload[14] = 5; // InterpolationModeNearestNeighbor
        payload[15] = 4; // PixelOffsetModeHalf
        let m = [1.0f32, 0.0, 0.0, 1.0, dx, dy];
        payload[16..40].copy_from_slice(&encode_matrix_bytes(&m));
        if let Some(table) = palette_table {
            payload[40..296].copy_from_slice(table);
        }
        push_ts_record(buf, EMFPLUS_SET_TS_GRAPHICS, 0, &payload);
    }

    #[test]
    fn ts_client_record_lifecycle_palette_clip_graphics_and_bounds() {
        unsafe {
            clear();
            // 1. Before GdiplusStartup: all action types return GdiplusNotInitialized (18).
            assert_eq!(
                GdipPlayTSClientRecord(0, 0, null(), 0, null_mut()),
                STATUS_GDIPLUS_NOT_INITIALIZED
            );
            assert_eq!(
                GdipPlayTSClientRecord(0, 5, null(), 0, null_mut()),
                STATUS_GDIPLUS_NOT_INITIALIZED
            );

            let token = startup();
            let dc1 = TestDc::new(32, 32);
            let dc2 = TestDc::new(32, 32);

            // 2. Action 0 returns protocol version 0x271b (10011) regardless of HDC/data.
            assert_eq!(
                GdipPlayTSClientRecord(0, 0, null(), 0, null_mut()),
                TS_CLIENT_VERSION
            );
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 0, null(), 0, null_mut()),
                TS_CLIENT_VERSION
            );

            // 3. Invalid action codes return InvalidParameter (2).
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, -1, null(), 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 6, null(), 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );

            // 4. Action 1 rejects NULL/invalid HDC with GenericError (1).
            assert_eq!(
                GdipPlayTSClientRecord(0, 1, null(), 0, null_mut()),
                STATUS_GENERIC_ERROR
            );
            assert_eq!(
                GdipPlayTSClientRecord(0xdead_beef, 1, null(), 0, null_mut()),
                STATUS_GENERIC_ERROR
            );

            // 5. Action 3 (color depth) works before action 1; validates size == 4 & pointer.
            assert_eq!(
                GdipPlayTSClientRecord(0, 3, null(), 4, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let unaligned_bpp = [0xAAu8, 8, 0, 0, 0, 0xBB];
            assert_eq!(
                GdipPlayTSClientRecord(0, 3, unaligned_bpp.as_ptr().add(1), 3, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipPlayTSClientRecord(0, 3, unaligned_bpp.as_ptr().add(1), 4, null_mut()),
                STATUS_OK
            );
            assert_eq!(
                ts_state().lock().unwrap().pixel_format,
                PIXEL_FORMAT_8BPP_INDEXED
            );

            // Action 4 (palette) fails before action 1 (no active graphics).
            let mut pal_raw = vec![0x55u8; 1026];
            for i in 0..256 {
                pal_raw[1 + i * 4] = i as u8; // R
                pal_raw[1 + i * 4 + 1] = (255 - i) as u8; // G
                pal_raw[1 + i * 4 + 2] = (i ^ 0x5a) as u8; // B
                pal_raw[1 + i * 4 + 3] = 0xfe; // ignored flags
            }
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 4, pal_raw.as_ptr().add(1), 1024, null_mut()),
                STATUS_INVALID_PARAMETER
            );

            // 6. Action 1 initializes session and is idempotent.
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 1, null(), 0, null_mut()),
                STATUS_OK
            );
            assert_eq!(
                GdipPlayTSClientRecord(0, 1, null(), 0, null_mut()),
                STATUS_OK
            );

            // Action 4 succeeds with 8bpp depth + 1024-byte unaligned palette.
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 4, pal_raw.as_ptr().add(1), 1020, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 4, pal_raw.as_ptr().add(1), 1024, null_mut()),
                STATUS_OK
            );
            {
                let st = ts_state().lock().unwrap();
                let pal = st.display_palette.as_ref().unwrap();
                assert_eq!(pal[0], 0xFF00_FF5A);
                assert_eq!(pal[17], 0xFF11_EE4B);
                assert_eq!(pal[255], 0xFFFF_00A5);
            }
            // Switching depth to 16bpp/24bpp/32bpp maps exact pixel formats and rejects action 4.
            for (bpp, expected) in [
                (16u8, PIXEL_FORMAT_16BPP_RGB565),
                (24u8, PIXEL_FORMAT_24BPP_RGB),
                (32u8, PIXEL_FORMAT_32BPP_PARGB),
            ] {
                let d = [bpp, 0, 0, 0];
                assert_eq!(
                    GdipPlayTSClientRecord(dc1.hdc, 3, d.as_ptr(), 4, null_mut()),
                    STATUS_OK
                );
                assert_eq!(ts_state().lock().unwrap().pixel_format, expected);
                assert_eq!(
                    GdipPlayTSClientRecord(dc1.hdc, 4, pal_raw.as_ptr().add(1), 1024, null_mut()),
                    STATUS_INVALID_PARAMETER
                );
            }

            // 7. Action 5: framing validation & bad pointers.
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 5, null(), 12, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let tiny = [0u8; 7];
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 5, tiny.as_ptr(), 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 5, tiny.as_ptr(), 7, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let bad_size = [0x09u8, 0x40, 0, 0, 4, 0, 0, 0]; // size 4 < 8
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 5, bad_size.as_ptr(), 8, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let over_size = [0x09u8, 0x40, 0, 0, 20, 0, 0, 0]; // size 20 > 8
            assert_eq!(
                GdipPlayTSClientRecord(dc1.hdc, 5, over_size.as_ptr(), 8, null_mut()),
                STATUS_INVALID_PARAMETER
            );

            // 8. Action 5: persistent brush in slot 5 + EmfPlusSetTSClip placed AFTER FillRects
            //    with unaligned dirtyRect + guard sentinels + preserved caller SetBoundsRect.
            let caller_bounds = GdiRect {
                left: 20,
                top: 21,
                right: 25,
                bottom: 26,
            };
            assert_ne!(
                gdi32::SetBoundsRect(dc1.hdc, &caller_bounds, DCB_SET | DCB_ENABLE),
                0
            );

            let mut frame1 = Vec::new();
            solid_brush_record(&mut frame1, 5, 0xFF10_2030);
            fill_rect_slot_short(&mut frame1, 5, 0, 0, 32, 32);
            ts_clip_uncompressed(&mut frame1, &[(2, 3, 10, 9), (14, 12, 20, 18)]);

            let mut rect_buf = [0xCCu8; 20];
            let unaligned_rect = rect_buf.as_mut_ptr().add(1).cast::<GdiRect>();
            assert_eq!(
                GdipPlayTSClientRecord(
                    dc1.hdc,
                    5,
                    frame1.as_ptr(),
                    frame1.len() as u32,
                    unaligned_rect,
                ),
                STATUS_OK
            );
            assert_eq!(
                (rect_buf[0], rect_buf[17], rect_buf[18], rect_buf[19]),
                (0xCC, 0xCC, 0xCC, 0xCC)
            );
            assert_eq!(
                unaligned_rect.read_unaligned(),
                GdiRect {
                    left: 2,
                    top: 3,
                    right: 20,
                    bottom: 18,
                }
            );
            // ARGB 0xFF102030 -> COLORREF 0x00302010
            assert_eq!(dc1.pixel(5, 5), 0x0030_2010);
            assert_eq!(dc1.pixel(16, 15), 0x0030_2010);
            assert_eq!(dc1.pixel(0, 0), 0x0000_0000);
            assert_eq!(dc1.pixel(12, 10), 0x0000_0000);

            // Caller DC bounds rect must be restored intact.
            let mut restored = GdiRect::default();
            assert_eq!(gdi32::GetBoundsRect(dc1.hdc, &mut restored, 0), DCB_SET);
            assert_eq!(restored, caller_bounds);

            // 9. Compressed EmfPlusSetTSClip (7-bit + 15-bit signed deltas) and clip reset.
            let mut frame2 = Vec::new();
            fill_rect_inline_short(&mut frame2, 0xFFAA_BBCC, 0, 0, 32, 32);
            ts_clip_compressed(&mut frame2, &[(1, 1, 4, 4), (24, 24, 29, 28)]);
            let mut dirty2 = GdiRect::default();
            assert_eq!(
                GdipPlayTSClientRecord(
                    dc1.hdc,
                    5,
                    frame2.as_ptr(),
                    frame2.len() as u32,
                    &mut dirty2,
                ),
                STATUS_OK
            );
            assert_eq!(
                dirty2,
                GdiRect {
                    left: 1,
                    top: 1,
                    right: 29,
                    bottom: 28,
                }
            );
            assert_eq!(dc1.pixel(2, 2), 0x00CC_BBAA);
            assert_eq!(dc1.pixel(26, 26), 0x00CC_BBAA);
            assert_eq!(dc1.pixel(15, 15), 0x0030_2010); // untouched by clipped frame2

            // 10. SetTSClip-only buffer leaves dirtyRect untouched.
            let mut clip_only = Vec::new();
            ts_clip_uncompressed(&mut clip_only, &[(0, 0, 4, 4)]);
            let sentinel = GdiRect {
                left: 11,
                top: 22,
                right: 33,
                bottom: 44,
            };
            let mut untouched = sentinel;
            assert_eq!(
                GdipPlayTSClientRecord(
                    dc1.hdc,
                    5,
                    clip_only.as_ptr(),
                    clip_only.len() as u32,
                    &mut untouched,
                ),
                STATUS_OK
            );
            assert_eq!(untouched, sentinel);

            // 11. Non-drawing record yields {INT_MAX, INT_MAX, INT_MIN, INT_MIN} in dirtyRect.
            let mut no_draw = Vec::new();
            push_ts_record(&mut no_draw, 0x4003, 0, b"noop"); // EmfPlusComment
            let mut empty_dirty = sentinel;
            assert_eq!(
                GdipPlayTSClientRecord(
                    dc1.hdc,
                    5,
                    no_draw.as_ptr(),
                    no_draw.len() as u32,
                    &mut empty_dirty,
                ),
                STATUS_OK
            );
            assert_eq!(
                empty_dirty,
                GdiRect {
                    left: i32::MAX,
                    top: i32::MAX,
                    right: i32::MIN,
                    bottom: i32::MIN,
                }
            );

            // 12. EmfPlusSetTSGraphics (0x4039) sets world transform + compositing mode + 256B table.
            let mut pal_xlate = [0u8; 256];
            for (i, b) in pal_xlate.iter_mut().enumerate() {
                *b = (255 - i) as u8;
            }
            let mut frame3 = Vec::new();
            ts_graphics_record(&mut frame3, 1, 6.0, 4.0, Some(&pal_xlate));
            // SourceCopy (mode=1) with semi-transparent color overwrites without blending.
            fill_rect_inline_short(&mut frame3, 0x8044_5566, 0, 0, 3, 2);
            let mut dirty3 = GdiRect::default();
            assert_eq!(
                GdipPlayTSClientRecord(
                    dc1.hdc,
                    5,
                    frame3.as_ptr(),
                    frame3.len() as u32,
                    &mut dirty3,
                ),
                STATUS_OK
            );
            assert_eq!(
                dirty3,
                GdiRect {
                    left: 6,
                    top: 4,
                    right: 9,
                    bottom: 6,
                }
            );
            assert_eq!(dc1.pixel(7, 5), 0x0066_5544);

            // 13. Switching HDC preserves persistent 64-slot object table (brush slot 5).
            let mut frame4 = Vec::new();
            fill_rect_slot_short(&mut frame4, 5, 3, 4, 5, 6);
            let mut dirty4 = GdiRect::default();
            assert_eq!(
                GdipPlayTSClientRecord(
                    dc2.hdc,
                    5,
                    frame4.as_ptr(),
                    frame4.len() as u32,
                    &mut dirty4,
                ),
                STATUS_OK
            );
            assert_eq!(
                dirty4,
                GdiRect {
                    left: 3,
                    top: 4,
                    right: 8,
                    bottom: 10,
                }
            );
            assert_eq!(dc2.pixel(5, 6), 0x0030_2010);
            assert_eq!(dc2.pixel(0, 0), 0x0000_0000);

            // 14. Failed HDC switch returns OutOfMemory (3) and invalidates active graphics
            //     until re-initialized via action 1 (keeping object table intact).
            assert_eq!(
                GdipPlayTSClientRecord(
                    0xdead_beef,
                    5,
                    frame4.as_ptr(),
                    frame4.len() as u32,
                    null_mut(),
                ),
                STATUS_OUT_OF_MEMORY
            );
            assert_eq!(
                GdipPlayTSClientRecord(
                    dc2.hdc,
                    5,
                    frame4.as_ptr(),
                    frame4.len() as u32,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipPlayTSClientRecord(dc2.hdc, 1, null(), 0, null_mut()),
                STATUS_OK
            );

            // 15. Action 2 shuts down session and clears object table (slot 5 is now gone).
            assert_eq!(
                GdipPlayTSClientRecord(dc2.hdc, 2, null(), 0, null_mut()),
                STATUS_OK
            );
            assert_eq!(
                GdipPlayTSClientRecord(dc2.hdc, 2, null(), 0, null_mut()),
                STATUS_OK
            );
            assert_eq!(
                GdipPlayTSClientRecord(
                    dc2.hdc,
                    5,
                    frame4.as_ptr(),
                    frame4.len() as u32,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipPlayTSClientRecord(dc2.hdc, 1, null(), 0, null_mut()),
                STATUS_OK
            );
            let mut post_reset_dirty = sentinel;
            assert_eq!(
                GdipPlayTSClientRecord(
                    dc2.hdc,
                    5,
                    frame4.as_ptr(),
                    frame4.len() as u32,
                    &mut post_reset_dirty,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(post_reset_dirty, sentinel);

            // 16. GdiplusShutdown cleans up and returns to GdiplusNotInitialized.
            GdiplusShutdown(token);
            clear();
            assert_eq!(
                GdipPlayTSClientRecord(0, 0, null(), 0, null_mut()),
                STATUS_GDIPLUS_NOT_INITIALIZED
            );
        }
    }
}
