//! Guest-local Win64 `win32u.dll` DirectDraw fullscreen sprite syscalls:
//! `NtGdiDdCreateFullscreenSprite`, `NtGdiDdNotifyFullscreenSpriteUpdate`, and
//! `NtGdiDdDestroyFullscreenSprite`.
//!
//! # Implemented exports (3 `win32u.dll` syscalls)
//! - `NtGdiDdCreateFullscreenSprite(hdc, color, ph_sprite, phdc_sprite) -> NTSTATUS`
//!   Validates a live drawable display DC (`CreateDC("DISPLAY" / "\\\\.\\DISPLAYn")`,
//!   `GetDC(NULL)`, or a live window DC) and disjoint writable 8-byte guest output
//!   slots, rejects when DWM composition is inactive (`STATUS_NOT_SUPPORTED`),
//!   allocates a bounded 32-bpp top-down BGRA sprite backing sized to the DC's
//!   target guest monitor and fills every pixel with `color & 0x00FF_FFFF`,
//!   binds that backing to an independently caller-owned memory DC (`OBJ_MEMDC`),
//!   registers the fullscreen sprite initially hidden with color-key `color & 0x00FF_FFFF`,
//!   and writes `(h_sprite, hdc_sprite)` via unaligned stores.
//! - `NtGdiDdNotifyFullscreenSpriteUpdate(hdc, h_sprite) -> NTSTATUS`
//!   Validates a live drawable DC (display or memory DC — retail `ddraw.dll`
//!   passes its `CreateCompatibleDC(0)` shadow DC) and live sprite handle,
//!   flushes any batched GDI pixels, snapshots the sprite backing's actual pixels
//!   into the compositor's published frame buffer, and marks the sprite visible
//!   for guest desktop capture (`compose_desktop_bgra`).
//! - `NtGdiDdDestroyFullscreenSprite(hdc, h_sprite) -> NTSTATUS`
//!   Validates a live drawable DC and live sprite handle, removes the sprite from
//!   desktop composition, and releases its published frame (reclaiming the backing
//!   bitmap immediately if `hdc_sprite` was already deleted, or deferring backing
//!   cleanup until `DeleteDC(hdc_sprite)` while keeping `hdc_sprite` live and
//!   independently usable by the caller).
//!
//! # Primary factual ABI, kernel, and caller evidence (static read-only inspection)
//! - Retail `win32kfull.sys` + matching PDB (`refs357.py`):
//!   - `NtGdiDdCreateFullscreenSprite` (`0x316080`): constructs `APIDCOBJ(hdc)`
//!     (`STATUS_INVALID_PARAMETER = 0xC000000D` on invalid DC), delegates to
//!     `SpDdCreateFullscreenSprite(XDCOBJ&, COLORREF, HANDLE*, HDC*)` (`0x31184c..0x311e10`):
//!     returns `STATUS_NOT_SUPPORTED = 0xC00000BB` if `!IsDwmActive()` (`0x31193f`);
//!     validates live LDDM display `PDEV` (`bLddmDriver`, `0x31197d`); computes
//!     monitor bounds from `PDEV + 0xa10/0xa14` (`ptlOrigin`) and `DEVMODEW + 0xac/0xb0`
//!     (`dmPelsWidth/Height`, `0x31198a..0x3119cc`); creates sprite via `GreCreateSprite`
//!     (`0x311a0c`, flags `0x9900`), sets initial visibility `false` via
//!     `vSpDwmUpdateSpriteVisibility(sprite, false)` (`0x311a72`), creates logical
//!     surface (`bSpDwmCreateLogicalSurface`, `0x311ab6`), fills surface with
//!     `color & 0x00FF_FFFF` via `PATCOPY` (`0xf0f0`, `0x311c5c..0x311ccc`), updates
//!     sprite with `ULW_COLORKEY` (`0x20400001`) + `crKey = color` (`GreUpdateSprite`,
//!     `0x311cf0..0x311d25`), creates an independently caller-owned memory DC via
//!     `GreCreateDisplayDC(hdev, DCTYPE_MEMORY=1, 0)` (`0x311d34`), selects the
//!     surface (`GreSelectBitmap`, `0x311d91`), and copies the 8-byte output handles
//!     to user buffers (`0x311b22..0x311b6a`).
//!   - `NtGdiDdNotifyFullscreenSpriteUpdate` (`0x316330`): `APIDCOBJ(hdc)` ->
//!     `SpDdNotifyFullscreenSpriteUpdate(XDCOBJ&, HANDLE)` (`0x311ecc..0x31202f`):
//!     returns `STATUS_INVALID_HANDLE = 0xC0000008` when `!IsDwmActive()` or sprite
//!     lookup fails (`0x311fd2`); otherwise calls `vSpDwmUpdateSpriteVisibility(sprite, true)`
//!     (`0x311f40`) and queues dirty surface update (`vSpUpdateDirtyRgn`,
//!     `GreAddLogicalSurfaceToDirtyQueue` / `DwmAsyncDirtySprite`).
//!   - `NtGdiDdDestroyFullscreenSprite` (`0x3162e0`): `APIDCOBJ(hdc)` ->
//!     `SpDdDestroyFullscreenSprite(XDCOBJ&, HANDLE)` (`0x311e18..0x311ec0`):
//!     calls `GreDeleteSprite(hdev, NULL, hSprite, 1)`; returns `STATUS_SUCCESS`
//!     when deleted, else `STATUS_INVALID_PARAMETER = 0xC000000D`.
//! - Retail `win32u.dll` exports all three names (`NtGdiDdCreateFullscreenSprite`,
//!   `NtGdiDdNotifyFullscreenSpriteUpdate`, `NtGdiDdDestroyFullscreenSprite`).
//! - Retail `ddraw.dll` + matching PDB:
//!   - `LockPrimaryShadow` (`0x4e9a4`): calls `DdCreateFullscreenSprite(hdcDisplay, g_crShadowBuf /* 0x00ff00ff at 0x8cf50 */, &hSprite, &hdcSprite)` (`0x4ea31`), creates a `CreateCompatibleDC(0)` + 32-bpp DIB shadow DC (`CreatePrimaryShadow`, `0x48bf4`), and destroys via `DdDestroyFullscreenSprite` on error (`0x4eb16`).
//!   - `UnlockPrimaryShadow` (`0x50fcc`): `BitBlt`s `hdcShadow -> hdcSprite` (`0x510c0`), then calls `DdNotifyFullscreenSpriteUpdate(hdcShadow, hSprite)` (`0x510dc`), accepting `NT_SUCCESS` or `STATUS_INVALID_HANDLE` (`0x510ee`).
//!   - `CleanupPrimaryShadowAndSprite` (`0x47d3c`): calls `DdDestroyFullscreenSprite(hdcShadow, hSprite)` (`0x47d53`).
//!
//! # Desktop composition and ownership
//! - [`compose_desktop_bgra`]: call from `win32u::cap171::composite_guest_desktop_bgra`
//!   after compositing top-level guest windows so `NtDesktopCaptureBits` and
//!   `NtGdiDdDDICreateOutputDupl` observe published fullscreen sprite pixels.
//! - [`owns_bitmap`]: call from `gdi32::{SelectObject, DeleteObject}` under `objs()`
//!   to prevent guest code from deselecting, re-selecting into another DC, or
//!   manually deleting a sprite's kernel-owned backing bitmap.
//! - [`on_dc_deleted`]: call from `gdi32::DeleteDC` under `objs()` right after
//!   removing `hdc` to reclaim the sprite backing bitmap handle from `objs()`
//!   (dropping the returned `Option<Obj>` outside `objs()`).
//!
//! # Lock ordering & bounds
//! Lock order: `objs()` -> `SPRITES` -> output watches and guest VM.
//! `compose_desktop_bgra` only briefly clones
//! `Arc<PublishedFrame>` under `SPRITES` and composites lock-free. Active sprites
//! and total backing + published pixel memory are capped by [`MAX_ACTIVE_SPRITES`],
//! [`MAX_SPRITE_BYTES`], and [`MAX_TOTAL_SPRITE_BYTES`]. None of the three syscalls
//! modifies `TEB.LastErrorValue`.

use super::*;
use crate::misc::dwmapi;
use crate::user32::{monitor, RECT};
use std::collections::BTreeMap;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008u32 as i32;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as i32;
const STATUS_NO_MEMORY: NTSTATUS = 0xC000_0017u32 as i32;
const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BBu32 as i32;

const MAX_ACTIVE_SPRITES: usize = 16;
const MAX_TRACKED_BITMAPS: usize = MAX_ACTIVE_SPRITES * 2;
const MAX_SPRITE_BYTES: usize = 256 * 1024 * 1024;
const MAX_TOTAL_SPRITE_BYTES: usize = 512 * 1024 * 1024;

// Charge the allocation, not the handle. A concurrent capture may still own
// an old frame after a notify replaces it or the sprite is destroyed.
static PIXEL_BYTES: AtomicUsize = AtomicUsize::new(0);
struct PixelCharge(usize);

impl PixelCharge {
    fn reserve(bytes: usize) -> Option<Self> {
        PIXEL_BYTES
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes)
                    .filter(|&n| n <= MAX_TOTAL_SPRITE_BYTES)
            })
            .ok()?;
        Some(Self(bytes))
    }
}

impl Drop for PixelCharge {
    fn drop(&mut self) {
        PIXEL_BYTES.fetch_sub(self.0, Ordering::Relaxed);
    }
}

struct PublishedFrame {
    pixels: Vec<u8>,
    _charge: PixelCharge,
}

struct FullscreenSprite {
    rect: RECT,
    width: usize,
    height: usize,
    stride: usize,
    byte_len: usize,
    key_bgr: [u8; 3],
    backing: Arc<BitmapBuffer>,
    visible: bool,
    order: u64,
    published: Option<Arc<PublishedFrame>>,
}

struct SpriteBitmap {
    hdc: usize,
}

#[derive(Default)]
struct SpriteTable {
    next_order: u64,
    sprites: BTreeMap<usize, FullscreenSprite>,
    bitmaps: HashMap<usize, SpriteBitmap>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DisplayTarget {
    Source(u32),
    Primary,
    Window(usize),
}

struct CompositeLayer {
    order: u64,
    rect: RECT,
    width: usize,
    height: usize,
    stride: usize,
    key_bgr: [u8; 3],
    frame: Arc<PublishedFrame>,
}

static SPRITES: OnceLock<Mutex<SpriteTable>> = OnceLock::new();
static ACTIVE_BITMAPS: AtomicUsize = AtomicUsize::new(0);

fn sprites() -> &'static Mutex<SpriteTable> {
    SPRITES.get_or_init(|| Mutex::new(SpriteTable::default()))
}

#[inline]
fn colorref_to_bgr(color: u32) -> [u8; 3] {
    let rgb = color & 0x00FF_FFFF;
    [
        ((rgb >> 16) & 0xFF) as u8, // B
        ((rgb >> 8) & 0xFF) as u8,  // G
        (rgb & 0xFF) as u8,         // R
    ]
}

fn outputs_disjoint(a: *mut usize, b: *mut usize) -> bool {
    let width = std::mem::size_of::<usize>();
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(width), b0.checked_add(width)) else {
        return false;
    };
    a1 <= b0 || b1 <= a0
}

fn classify_display_dc(objects: &HashMap<usize, Obj>, hdc: usize) -> Option<DisplayTarget> {
    let Obj::Dc(dc) = objects.get(&hdc)? else {
        return None;
    };
    if dc.info_dc || dc.printer.is_some() || dc.meta.is_some() {
        return None;
    }
    if let Some(source) = dc.display_source {
        Some(DisplayTarget::Source(source))
    } else if dc.window != 0 {
        Some(DisplayTarget::Window(dc.window))
    } else if hdc == WINDOW_DC_BASE {
        Some(DisplayTarget::Primary)
    } else {
        None
    }
}

fn is_live_sprite_dc(objects: &HashMap<usize, Obj>, hdc: usize) -> bool {
    matches!(
        objects.get(&hdc),
        Some(Obj::Dc(dc)) if !dc.info_dc && dc.printer.is_none() && dc.meta.is_none()
    )
}

fn resolve_monitor_rect(target: DisplayTarget) -> Option<RECT> {
    let source = match target {
        DisplayTarget::Source(source) => source,
        DisplayTarget::Primary => monitor::display_source(None)?,
        DisplayTarget::Window(hwnd) => monitor::window_display_source(hwnd)?,
    };
    let rect = monitor::guest_monitors(false).get(source as usize)?.rect;
    (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
}

fn allocate_filled_surface(width: usize, height: usize, key_bgr: [u8; 3]) -> Option<BitmapData> {
    if width == 0 || height == 0 || width > i32::MAX as usize || height > i32::MAX as usize {
        return None;
    }
    let stride = width.checked_mul(4)?;
    let byte_len = stride
        .checked_mul(height)
        .filter(|&n| n > 0 && n <= MAX_SPRITE_BYTES)?;
    let charge = PixelCharge::reserve(byte_len)?;
    let bits = crate::heap::ProcessView::new(byte_len)?;
    let backing = BitmapBuffer::external(bits.as_ptr() as usize, Some(Arc::new((bits, charge))));
    let fill = [key_bgr[0], key_bgr[1], key_bgr[2], 0xFF];
    // SAFETY: `bits` is a fresh private heap allocation of `byte_len` bytes owned
    // exclusively by `backing` until inserted into `objs()` / `SPRITES`.
    unsafe {
        let dst = std::slice::from_raw_parts_mut(backing.bits_ptr as *mut u8, byte_len);
        for px in dst.chunks_exact_mut(4) {
            px.copy_from_slice(&fill);
        }
    }
    Some(BitmapData {
        dimension: (0, 0),
        width,
        height,
        bpp: 32,
        planes: 1,
        top_down: true,
        is_dib: false,
        masks: None,
        colors: Arc::default(),
        backing,
        stride,
        byte_len,
    })
}

/// Returns `true` when `hbm` is a kernel-owned fullscreen sprite backing bitmap.
///
/// Parent integration hook for `gdi32::{SelectObject, DeleteObject}` (called
/// under `objs()`). Prevents guest code from deselecting, re-selecting into
/// another DC, or manually deleting the sprite's backing surface.
pub(super) fn owns_bitmap(hbm: usize) -> bool {
    if hbm == 0 || ACTIVE_BITMAPS.load(Ordering::Acquire) == 0 {
        return false;
    }
    sprites()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bitmaps
        .contains_key(&hbm)
}

/// Cleans up a fullscreen sprite backing bitmap when its independently
/// caller-owned memory DC is deleted via `DeleteDC`.
///
/// Parent integration hook for `gdi32::DeleteDC` (called under `objs()` right
/// after removing `hdc`). Returns the removed backing `Obj` so `DeleteDC` drops
/// it outside `objs()`. If the associated sprite is still live, the sprite
/// retains its `Arc<BitmapBuffer>` until `NtGdiDdDestroyFullscreenSprite`.
pub(super) fn on_dc_deleted(
    objects: &mut batch::Access<'_>,
    hdc: usize,
    bitmap: usize,
) -> Option<Obj> {
    if bitmap == 0 || ACTIVE_BITMAPS.load(Ordering::Acquire) == 0 {
        return None;
    }
    let matched = {
        let mut state = sprites().lock().unwrap_or_else(|e| e.into_inner());
        if state.bitmaps.get(&bitmap).is_some_and(|e| e.hdc == hdc) {
            state.bitmaps.remove(&bitmap);
            ACTIVE_BITMAPS.fetch_sub(1, Ordering::Release);
            true
        } else {
            false
        }
    };
    matched.then(|| objects.remove(&bitmap)).flatten()
}

/// Composites visible, notified fullscreen sprites in creation order into a
/// top-down 32-bpp BGRA guest desktop capture buffer `[cap_x, cap_x + width)
/// x [cap_y, cap_y + height)`.
///
/// Parent integration hook for `win32u::cap171::composite_guest_desktop_bgra`
/// (which feeds both `NtDesktopCaptureBits` and `NtGdiDdDDICreateOutputDupl`).
/// Pixels matching a sprite's `COLORREF` color key (`crColor & 0x00FF_FFFF`,
/// matching `SpDdCreateFullscreenSprite`'s `ULW_COLORKEY` update) remain
/// transparent; all other pixels composite opaquely with alpha `0xFF`.
/// Never acquires `objs()`, modifies `TEB.LastErrorValue`, or runs guest code.
pub(crate) fn compose_desktop_bgra(
    cap_x: i32,
    cap_y: i32,
    width: u32,
    height: u32,
    dib_slice: &mut [u8],
) {
    if width == 0 || height == 0 || !dwmapi::composition_enabled() {
        return;
    }
    let w_usize = width as usize;
    let h_usize = height as usize;
    let Some(expected_len) = w_usize
        .checked_mul(h_usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return;
    };
    if dib_slice.len() < expected_len {
        return;
    }

    let mut layers: Vec<CompositeLayer> = {
        let state = sprites().lock().unwrap_or_else(|e| e.into_inner());
        state
            .sprites
            .values()
            .filter_map(|sprite| {
                if !sprite.visible {
                    return None;
                }
                let frame = sprite.published.as_ref()?;
                Some(CompositeLayer {
                    order: sprite.order,
                    rect: sprite.rect,
                    width: sprite.width,
                    height: sprite.height,
                    stride: sprite.stride,
                    key_bgr: sprite.key_bgr,
                    frame: Arc::clone(frame),
                })
            })
            .collect()
    };
    if layers.is_empty() {
        return;
    }
    layers.sort_by_key(|layer| layer.order);

    let cap_x0 = i64::from(cap_x);
    let cap_y0 = i64::from(cap_y);
    let cap_x1 = cap_x0 + i64::from(width);
    let cap_y1 = cap_y0 + i64::from(height);

    for layer in &layers {
        let src_x0 = i64::from(layer.rect.left);
        let src_y0 = i64::from(layer.rect.top);
        let src_x1 = src_x0 + layer.width as i64;
        let src_y1 = src_y0 + layer.height as i64;
        let ix0 = cap_x0.max(src_x0);
        let iy0 = cap_y0.max(src_y0);
        let ix1 = cap_x1.min(src_x1);
        let iy1 = cap_y1.min(src_y1);
        if ix0 >= ix1 || iy0 >= iy1 {
            continue;
        }
        let pixels = &layer.frame.pixels;
        for sy in iy0..iy1 {
            let src_y = (sy - src_y0) as usize;
            let dst_y = (sy - cap_y0) as usize;
            let src_row_off = src_y * layer.stride;
            if src_row_off + layer.width * 4 > pixels.len() {
                break;
            }
            let dst_row_off = dst_y * w_usize * 4;
            for sx in ix0..ix1 {
                let src_x = (sx - src_x0) as usize;
                let dst_x = (sx - cap_x0) as usize;
                let s = src_row_off + src_x * 4;
                let b = pixels[s];
                let g = pixels[s + 1];
                let r = pixels[s + 2];
                if [b, g, r] == layer.key_bgr {
                    continue;
                }
                let d = dst_row_off + dst_x * 4;
                dib_slice[d] = b;
                dib_slice[d + 1] = g;
                dib_slice[d + 2] = r;
                dib_slice[d + 3] = 0xFF;
            }
        }
    }
}

/// Retail `win32u.dll!NtGdiDdCreateFullscreenSprite`
/// (`win32kfull!NtGdiDdCreateFullscreenSprite` `0x316080` ->
/// `SpDdCreateFullscreenSprite` `0x31184c`).
pub unsafe extern "win64" fn NtGdiDdCreateFullscreenSprite(
    hdc: usize,
    color: u32,
    ph_sprite: *mut usize,
    phdc_sprite: *mut usize,
) -> NTSTATUS {
    if !outputs_disjoint(ph_sprite, phdc_sprite) {
        return STATUS_INVALID_PARAMETER;
    }
    let capture = |p: *mut usize| {
        crate::heap::OutputSpan::capture(p as usize, std::mem::size_of::<usize>(), |addr, len| {
            guest_buffer(addr as *const u8, len, true)
        })
    };
    let (Some(out_sprite), Some(out_dc)) = (capture(ph_sprite), capture(phdc_sprite)) else {
        return STATUS_INVALID_PARAMETER;
    };

    let Some(target) = ({
        let objects = objs().lock().unwrap_or_else(|e| e.into_inner());
        classify_display_dc(&objects, hdc)
    }) else {
        return STATUS_INVALID_PARAMETER;
    };

    if !dwmapi::composition_enabled() {
        return STATUS_NOT_SUPPORTED;
    }

    let Some(rect) = resolve_monitor_rect(target) else {
        return STATUS_INVALID_PARAMETER;
    };
    let width_i64 = i64::from(rect.right) - i64::from(rect.left);
    let height_i64 = i64::from(rect.bottom) - i64::from(rect.top);
    if width_i64 <= 0
        || height_i64 <= 0
        || width_i64 > i64::from(i32::MAX)
        || height_i64 > i64::from(i32::MAX)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let width = width_i64 as usize;
    let height = height_i64 as usize;
    let Some(stride) = width.checked_mul(4) else {
        return STATUS_NO_MEMORY;
    };
    let Some(byte_len) = stride
        .checked_mul(height)
        .filter(|&n| n > 0 && n <= MAX_SPRITE_BYTES)
    else {
        return STATUS_NO_MEMORY;
    };

    {
        let state = sprites().lock().unwrap_or_else(|e| e.into_inner());
        if state.sprites.len() >= MAX_ACTIVE_SPRITES || state.bitmaps.len() >= MAX_TRACKED_BITMAPS {
            return STATUS_NO_MEMORY;
        }
    }

    let key_bgr = colorref_to_bgr(color);
    let Some(bitmap) = allocate_filled_surface(width, height, key_bgr) else {
        return STATUS_NO_MEMORY;
    };

    {
        let mut objects = objs().lock().unwrap_or_else(|e| e.into_inner());
        if classify_display_dc(&objects, hdc) != Some(target) {
            return STATUS_INVALID_PARAMETER;
        }
        if objects.try_reserve(2).is_err() {
            return STATUS_NO_MEMORY;
        }

        let mut state = sprites().lock().unwrap_or_else(|e| e.into_inner());
        if state.sprites.len() >= MAX_ACTIVE_SPRITES
            || state.bitmaps.len() >= MAX_TRACKED_BITMAPS
            || state.bitmaps.try_reserve(1).is_err()
        {
            return STATUS_NO_MEMORY;
        }

        let h_sprite = reserve_object_handle();
        let hbm_sprite = reserve_object_handle();
        let hdc_sprite = reserve_object_handle();

        // No handle lookup can observe this pair until both tables unlock.
        // If either allocation was retired, publish neither and drop the surface.
        if !out_sprite.publish(Some(&out_dc), || {
            ph_sprite.write_unaligned(h_sprite);
            phdc_sprite.write_unaligned(hdc_sprite);
        }) {
            return STATUS_INVALID_PARAMETER;
        }

        let mut dc = DcData::new(0);
        dc.bitmap = hbm_sprite;
        dc.layout_width = width as i32;

        let order = state.next_order;
        state.next_order = state.next_order.wrapping_add(1);
        let backing = Arc::clone(&bitmap.backing);

        objects.insert_backing(hbm_sprite, bitmap);
        objects.insert(hdc_sprite, Obj::Dc(dc));

        state.sprites.insert(
            h_sprite,
            FullscreenSprite {
                rect,
                width,
                height,
                stride,
                byte_len,
                key_bgr,
                backing,
                visible: false,
                order,
                published: None,
            },
        );
        state
            .bitmaps
            .insert(hbm_sprite, SpriteBitmap { hdc: hdc_sprite });
        ACTIVE_BITMAPS.fetch_add(1, Ordering::Release);
    }
    STATUS_SUCCESS
}

/// Retail `win32u.dll!NtGdiDdNotifyFullscreenSpriteUpdate`
/// (`win32kfull!NtGdiDdNotifyFullscreenSpriteUpdate` `0x316330` ->
/// `SpDdNotifyFullscreenSpriteUpdate` `0x311ecc`).
pub unsafe extern "win64" fn NtGdiDdNotifyFullscreenSpriteUpdate(
    hdc: usize,
    h_sprite: usize,
) -> NTSTATUS {
    let mut retired: Option<Arc<PublishedFrame>> = None;
    let status = {
        // Locking `objs()` flushes any pending batched GDI pixels (`SetPixelV`)
        // and serializes pixel reads against concurrent GDI drawing on `hdc_sprite`.
        let objects = objs().lock().unwrap_or_else(|e| e.into_inner());
        if !is_live_sprite_dc(&objects, hdc) {
            return STATUS_INVALID_PARAMETER;
        }
        if !dwmapi::composition_enabled() {
            return STATUS_INVALID_HANDLE;
        }

        let mut state = sprites().lock().unwrap_or_else(|e| e.into_inner());
        let Some(sprite) = state.sprites.get_mut(&h_sprite) else {
            return STATUS_INVALID_HANDLE;
        };
        let src_ptr = sprite.backing.bits_ptr as *const u8;
        if src_ptr.is_null() || sprite.byte_len == 0 {
            return STATUS_INVALID_HANDLE;
        }

        if let Some(frame) = sprite.published.as_mut().and_then(Arc::get_mut) {
            debug_assert_eq!(frame.pixels.len(), sprite.byte_len);
            std::ptr::copy_nonoverlapping(src_ptr, frame.pixels.as_mut_ptr(), sprite.byte_len);
        } else {
            let Some(charge) = PixelCharge::reserve(sprite.byte_len) else {
                return STATUS_NO_MEMORY;
            };
            let mut pixels = Vec::new();
            if pixels.try_reserve_exact(sprite.byte_len).is_err() {
                return STATUS_NO_MEMORY;
            }
            pixels.resize(sprite.byte_len, 0);
            std::ptr::copy_nonoverlapping(src_ptr, pixels.as_mut_ptr(), sprite.byte_len);
            retired = sprite.published.replace(Arc::new(PublishedFrame {
                pixels,
                _charge: charge,
            }));
        }

        sprite.visible = true;
        STATUS_SUCCESS
    };
    drop(retired);
    status
}

/// Retail `win32u.dll!NtGdiDdDestroyFullscreenSprite`
/// (`win32kfull!NtGdiDdDestroyFullscreenSprite` `0x3162e0` ->
/// `SpDdDestroyFullscreenSprite` `0x311e18`).
pub unsafe extern "win64" fn NtGdiDdDestroyFullscreenSprite(
    hdc: usize,
    h_sprite: usize,
) -> NTSTATUS {
    let removed_sprite = {
        let objects = objs().lock().unwrap_or_else(|e| e.into_inner());
        if !is_live_sprite_dc(&objects, hdc) {
            return STATUS_INVALID_PARAMETER;
        }
        if !dwmapi::composition_enabled() {
            return STATUS_INVALID_PARAMETER;
        }

        let mut state = sprites().lock().unwrap_or_else(|e| e.into_inner());
        let Some(sprite) = state.sprites.remove(&h_sprite) else {
            return STATUS_INVALID_PARAMETER;
        };
        // DeleteDC owns bitmap removal, regardless of which handle dies first.
        sprite
    };
    drop(removed_sprite);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::teb;
    use crate::user32::window::{GetDC, ReleaseDC};
    use std::ptr::{null, null_mut};

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn primary_monitor_rect() -> RECT {
        let source = monitor::display_source(None).expect("primary display source");
        monitor::guest_monitors(false)[source as usize].rect
    }

    fn sprite_stats() -> (usize, usize, usize) {
        let state = sprites().lock().unwrap_or_else(|e| e.into_inner());
        (
            state.sprites.len(),
            state.bitmaps.len(),
            PIXEL_BYTES.load(Ordering::Relaxed),
        )
    }

    fn make_bgra_canvas(w: usize, h: usize, pixel: [u8; 4]) -> Vec<u8> {
        let mut buf = vec![0u8; w * h * 4];
        for px in buf.chunks_exact_mut(4) {
            px.copy_from_slice(&pixel);
        }
        buf
    }

    fn pixel_at(buf: &[u8], w: usize, x: usize, y: usize) -> [u8; 4] {
        let off = (y * w + x) * 4;
        [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]
    }

    #[test]
    fn create_fill_notify_compose_and_destroy_ddraw_lifecycle() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mon = primary_monitor_rect();
            let mon_w = (mon.right - mon.left) as usize;
            let mon_h = (mon.bottom - mon.top) as usize;

            let disp = CreateDCA(b"DISPLAY\0".as_ptr().cast(), null(), null(), null());
            assert_ne!(disp, 0);

            // Retail ddraw uses g_crShadowBuf = 0x00FF00FF; verify high byte masking too.
            let mut h_sprite: usize = 0;
            let mut hdc_sprite: usize = 0;
            teb::set_last_error(0x1234);
            assert_eq!(
                NtGdiDdCreateFullscreenSprite(disp, 0xAB_FF00FF, &mut h_sprite, &mut hdc_sprite),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x1234);
            assert_ne!(h_sprite, 0);
            assert_ne!(hdc_sprite, 0);
            assert_ne!(h_sprite, hdc_sprite);
            assert_eq!(GetObjectType(hdc_sprite), OBJ_MEMDC);
            assert_eq!(GetObjectType(h_sprite), 0);

            let hbm_sprite = GetCurrentObject(hdc_sprite, OBJ_BITMAP);
            assert_ne!(hbm_sprite, 0);
            assert_eq!(GetObjectType(hbm_sprite), OBJ_BITMAP);
            let mut bm_hdr = [0u8; 32];
            assert_eq!(GetObjectW(hbm_sprite, 32, bm_hdr.as_mut_ptr()), 32);
            assert_eq!(
                bm_hdr.as_ptr().add(4).cast::<i32>().read_unaligned(),
                mon_w as i32
            );
            assert_eq!(
                bm_hdr.as_ptr().add(8).cast::<i32>().read_unaligned(),
                mon_h as i32
            );
            assert_eq!(bm_hdr.as_ptr().add(18).cast::<u16>().read_unaligned(), 32);

            // Verify real color fill across corners (masked to 0x00FF00FF).
            assert_eq!(GetPixel(hdc_sprite, 0, 0), 0x00FF_00FF);
            assert_eq!(
                GetPixel(hdc_sprite, (mon_w - 1) as i32, (mon_h - 1) as i32),
                0x00FF_00FF
            );

            // Build a retail ddraw-style shadow memory DC + 32-bpp DIB section.
            let shadow_dc = CreateCompatibleDC(0);
            assert_ne!(shadow_dc, 0);
            let mut bmi = [0u32; 10];
            bmi[0] = 40;
            bmi[1] = 8;
            bmi[2] = (-8i32) as u32;
            bmi[3] = 0x0020_0001;
            let mut shadow_bits: *mut std::ffi::c_void = null_mut();
            let shadow_bm = CreateDIBSection(
                shadow_dc,
                bmi.as_ptr().cast(),
                0,
                &mut shadow_bits,
                null_mut(),
                0,
            );
            assert_ne!(shadow_bm, 0);
            assert!(!shadow_bits.is_null());
            let old_shadow_bm = SelectObject(shadow_dc, shadow_bm);
            // Fill shadow DIB with color key 0x00FF00FF, then paint (2,3) red and (4,5) green.
            for y in 0..8 {
                for x in 0..8 {
                    assert_eq!(SetPixel(shadow_dc, x, y, 0x00FF_00FF), 0x00FF_00FF);
                }
            }
            assert_eq!(SetPixel(shadow_dc, 2, 3, 0x0000_00FF), 0x0000_00FF); // R=0xFF
            assert_eq!(SetPixel(shadow_dc, 4, 5, 0x0000_FF00), 0x0000_FF00); // G=0xFF

            // BitBlt shadow -> hdc_sprite BEFORE Notify: sprite is still hidden!
            assert_eq!(
                BitBlt(hdc_sprite, 0, 0, 8, 8, shadow_dc, 0, 0, SRCCOPY),
                TRUE
            );
            assert_eq!(GetPixel(hdc_sprite, 2, 3), 0x0000_00FF);
            let bg = [0x10, 0x20, 0x30, 0xFF];
            let mut cap = make_bgra_canvas(8, 8, bg);
            compose_desktop_bgra(mon.left, mon.top, 8, 8, &mut cap);
            assert_eq!(pixel_at(&cap, 8, 2, 3), bg);
            assert_eq!(pixel_at(&cap, 8, 4, 5), bg);

            // Retail ddraw UnlockPrimaryShadow passes shadow_dc (a memory DC!) to Notify.
            teb::set_last_error(0x1234);
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(shadow_dc, h_sprite),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x1234);

            cap = make_bgra_canvas(8, 8, bg);
            compose_desktop_bgra(mon.left, mon.top, 8, 8, &mut cap);
            // Color-key pixel remains transparent; painted pixels composite opaquely.
            assert_eq!(pixel_at(&cap, 8, 0, 0), bg);
            assert_eq!(pixel_at(&cap, 8, 2, 3), [0x00, 0x00, 0xFF, 0xFF]);
            assert_eq!(pixel_at(&cap, 8, 4, 5), [0x00, 0xFF, 0x00, 0xFF]);

            // Uncommitted updates (including batched SetPixelV) must not change capture until Notify.
            let prev_batch = GdiSetBatchLimit(16);
            assert_eq!(SetPixelV(hdc_sprite, 2, 3, 0x00FF_0000), TRUE); // B=0xFF
            assert_eq!(SetPixelV(hdc_sprite, 4, 5, 0x00FF_00FF), TRUE); // restore key transparency
            cap = make_bgra_canvas(8, 8, bg);
            compose_desktop_bgra(mon.left, mon.top, 8, 8, &mut cap);
            assert_eq!(pixel_at(&cap, 8, 2, 3), [0x00, 0x00, 0xFF, 0xFF]);
            assert_eq!(pixel_at(&cap, 8, 4, 5), [0x00, 0xFF, 0x00, 0xFF]);

            // Second Notify flushes batched pixels and publishes the updated frame.
            let held = sprites().lock().unwrap().sprites[&h_sprite]
                .published
                .clone()
                .unwrap();
            let before = sprite_stats().2;
            let pressure = PixelCharge::reserve(MAX_TOTAL_SPRITE_BYTES - before).unwrap();
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(shadow_dc, h_sprite),
                STATUS_NO_MEMORY
            );
            drop(pressure);
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(shadow_dc, h_sprite),
                STATUS_SUCCESS
            );
            assert_eq!(sprite_stats().2, before + held.pixels.len());
            assert_eq!(pixel_at(&held.pixels, mon_w, 2, 3)[..3], [0, 0, 255]);
            drop(held);
            assert_eq!(sprite_stats().2, before);
            let _ = GdiSetBatchLimit(prev_batch.max(1));
            cap = make_bgra_canvas(8, 8, bg);
            compose_desktop_bgra(mon.left, mon.top, 8, 8, &mut cap);
            assert_eq!(pixel_at(&cap, 8, 2, 3), [0xFF, 0x00, 0x00, 0xFF]);
            assert_eq!(pixel_at(&cap, 8, 4, 5), bg);

            // Retail ddraw CleanupPrimaryShadowAndSprite passes shadow_dc to Destroy.
            teb::set_last_error(0x1234);
            assert_eq!(
                NtGdiDdDestroyFullscreenSprite(shadow_dc, h_sprite),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x1234);

            // Immediately removed from desktop capture; stale handle fails honestly.
            cap = make_bgra_canvas(8, 8, bg);
            compose_desktop_bgra(mon.left, mon.top, 8, 8, &mut cap);
            assert_eq!(pixel_at(&cap, 8, 2, 3), bg);
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(shadow_dc, h_sprite),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtGdiDdDestroyFullscreenSprite(shadow_dc, h_sprite),
                STATUS_INVALID_PARAMETER
            );

            // hdc_sprite remains independently caller-owned and drawable until DeleteDC.
            assert_eq!(GetObjectType(hdc_sprite), OBJ_MEMDC);
            assert_eq!(SetPixel(hdc_sprite, 1, 1, 0x0044_5566), 0x0044_5566);
            assert_eq!(GetPixel(hdc_sprite, 1, 1), 0x0044_5566);

            assert_eq!(DeleteDC(hdc_sprite), TRUE);
            assert_eq!(GetObjectType(hdc_sprite), 0);
            assert_eq!(GetObjectType(hbm_sprite), 0);
            assert!(!owns_bitmap(hbm_sprite));
            assert_eq!(sprite_stats(), (0, 0, 0));

            assert_eq!(SelectObject(shadow_dc, old_shadow_bm), shadow_bm);
            assert_eq!(DeleteObject(shadow_bm), TRUE);
            assert_eq!(DeleteDC(shadow_dc), TRUE);
            assert_eq!(DeleteDC(disp), TRUE);
        }
    }

    #[test]
    fn delete_dc_before_destroy_preserves_sprite_and_cleans_up() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mon = primary_monitor_rect();
            let screen_dc = GetDC(null_mut());
            assert_ne!(screen_dc, 0);

            let mut h_sprite: usize = 0;
            let mut hdc_sprite: usize = 0;
            assert_eq!(
                NtGdiDdCreateFullscreenSprite(
                    screen_dc,
                    0x0001_0203,
                    &mut h_sprite,
                    &mut hdc_sprite
                ),
                STATUS_SUCCESS
            );
            let hbm_sprite = GetCurrentObject(hdc_sprite, OBJ_BITMAP);
            assert_eq!(SetPixel(hdc_sprite, 3, 2, 0x00AA_BBCC), 0x00AA_BBCC);

            // Caller deletes hdc_sprite FIRST before notifying or destroying the sprite.
            assert_eq!(DeleteDC(hdc_sprite), TRUE);
            assert_eq!(GetObjectType(hdc_sprite), 0);
            assert_eq!(GetObjectType(hbm_sprite), 0);
            assert!(!owns_bitmap(hbm_sprite));

            // Sprite still owns Arc<BitmapBuffer>, so Notify safely publishes final pixels.
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(screen_dc, h_sprite),
                STATUS_SUCCESS
            );
            let bg = [0x05, 0x05, 0x05, 0xFF];
            let mut cap = make_bgra_canvas(6, 6, bg);
            compose_desktop_bgra(mon.left, mon.top, 6, 6, &mut cap);
            assert_eq!(pixel_at(&cap, 6, 0, 0), bg);
            assert_eq!(pixel_at(&cap, 6, 3, 2), [0xAA, 0xBB, 0xCC, 0xFF]);

            assert_eq!(
                NtGdiDdDestroyFullscreenSprite(screen_dc, h_sprite),
                STATUS_SUCCESS
            );
            cap = make_bgra_canvas(6, 6, bg);
            compose_desktop_bgra(mon.left, mon.top, 6, 6, &mut cap);
            assert_eq!(pixel_at(&cap, 6, 3, 2), bg);
            assert_eq!(sprite_stats(), (0, 0, 0));

            assert_eq!(ReleaseDC(null_mut(), screen_dc), 1);
        }
    }

    #[test]
    fn selection_and_deletion_safety_protects_sprite_bitmap() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let disp = CreateDCA(b"DISPLAY\0".as_ptr().cast(), null(), null(), null());
            let mut h_sprite: usize = 0;
            let mut hdc_sprite: usize = 0;
            assert_eq!(
                NtGdiDdCreateFullscreenSprite(disp, 0x0011_2233, &mut h_sprite, &mut hdc_sprite),
                STATUS_SUCCESS
            );
            let hbm_sprite = GetCurrentObject(hdc_sprite, OBJ_BITMAP);
            assert!(owns_bitmap(hbm_sprite));

            // Kernel-owned sprite surface cannot be deleted, deselected, or stolen.
            let custom_bm = CreateBitmap(4, 4, 1, 32, null());
            let other_dc = CreateCompatibleDC(0);
            assert_eq!(DeleteObject(hbm_sprite), FALSE);
            assert_eq!(SelectObject(hdc_sprite, custom_bm), 0);
            assert_eq!(
                SelectObject(hdc_sprite, stock_handle(DEFAULT_STOCK_BITMAP)),
                0
            );
            assert_eq!(SelectObject(other_dc, hbm_sprite), 0);
            assert_eq!(GetCurrentObject(hdc_sprite, OBJ_BITMAP), hbm_sprite);

            // Non-bitmap GDI selection and SaveDC/RestoreDC still work normally.
            let brush = CreateSolidBrush(0x0077_8899);
            let level = SaveDC(hdc_sprite);
            assert!(level > 0);
            let prev_brush = SelectObject(hdc_sprite, brush);
            assert_ne!(prev_brush, 0);
            assert_eq!(GetCurrentObject(hdc_sprite, OBJ_BRUSH), brush);
            assert_eq!(RestoreDC(hdc_sprite, level), TRUE);
            assert_eq!(GetCurrentObject(hdc_sprite, OBJ_BRUSH), prev_brush);
            assert_eq!(GetCurrentObject(hdc_sprite, OBJ_BITMAP), hbm_sprite);

            assert_eq!(
                NtGdiDdDestroyFullscreenSprite(disp, h_sprite),
                STATUS_SUCCESS
            );
            // Still protected while hdc_sprite remains alive.
            assert_eq!(DeleteObject(hbm_sprite), FALSE);
            assert_eq!(SelectObject(hdc_sprite, custom_bm), 0);

            assert_eq!(DeleteDC(hdc_sprite), TRUE);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(DeleteObject(custom_bm), TRUE);
            assert_eq!(DeleteDC(other_dc), TRUE);
            assert_eq!(DeleteDC(disp), TRUE);
            assert_eq!(sprite_stats(), (0, 0, 0));
        }
    }

    #[test]
    fn rejects_invalid_dcs_unwritable_and_overlapping_outputs_without_leaks() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let disp = CreateDCA(b"DISPLAY\0".as_ptr().cast(), null(), null(), null());
            let info_dc = CreateICA(b"DISPLAY\0".as_ptr().cast(), null(), null(), null());
            let mem_dc = CreateCompatibleDC(0);
            let compat_disp = CreateCompatibleDC(disp);
            let bm = CreateBitmap(2, 2, 1, 32, null());

            let mut out_s: usize = 0xDEAD_BEEF;
            let mut out_dc: usize = 0xCAFE_BABE;
            teb::set_last_error(0x5678);

            // Non-display / invalid DCs must fail without touching outputs.
            for bad_dc in [
                0,
                info_dc,
                mem_dc,
                compat_disp,
                bm,
                stock_handle(WHITE_BRUSH),
            ] {
                assert_eq!(
                    NtGdiDdCreateFullscreenSprite(bad_dc, 0, &mut out_s, &mut out_dc),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!((out_s, out_dc), (0xDEAD_BEEF, 0xCAFE_BABE));
            }

            // Temporarily converted info DC must be rejected, then accepted once restored.
            assert_eq!(make_info_dc(disp, true), TRUE);
            assert_eq!(
                NtGdiDdCreateFullscreenSprite(disp, 0, &mut out_s, &mut out_dc),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((out_s, out_dc), (0xDEAD_BEEF, 0xCAFE_BABE));
            assert_eq!(make_info_dc(disp, false), TRUE);

            // Null, invalid, read-only, and overlapping outputs must fail without leaking.
            let bad_ptr = usize::MAX as *mut usize;
            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            let ro_ptr = ro_page.cast::<usize>();

            let mut overlap_buf = [0xAAu8; 16];
            let p0 = overlap_buf.as_mut_ptr().cast::<usize>();
            let p4 = overlap_buf.as_mut_ptr().add(4).cast::<usize>();

            for (ps, pdc) in [
                (null_mut(), &mut out_dc as *mut usize),
                (&mut out_s as *mut usize, null_mut()),
                (bad_ptr, &mut out_dc as *mut usize),
                (&mut out_s as *mut usize, bad_ptr),
                (ro_ptr, &mut out_dc as *mut usize),
                (&mut out_s as *mut usize, ro_ptr),
                (&mut out_s as *mut usize, &mut out_s as *mut usize),
                (p0, p4),
            ] {
                assert_eq!(
                    NtGdiDdCreateFullscreenSprite(disp, 0, ps, pdc),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!((out_s, out_dc), (0xDEAD_BEEF, 0xCAFE_BABE));
            assert_eq!(overlap_buf, [0xAAu8; 16]);
            assert_eq!(sprite_stats(), (0, 0, 0));
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);

            // Unaligned writable outputs must succeed cleanly without clobbering canaries.
            let mut raw = [0x5Au8; 24];
            let unaligned_s = raw.as_mut_ptr().add(1).cast::<usize>();
            let unaligned_dc = raw.as_mut_ptr().add(9).cast::<usize>();
            assert_eq!(
                NtGdiDdCreateFullscreenSprite(disp, 0x0033_2211, unaligned_s, unaligned_dc),
                STATUS_SUCCESS
            );
            assert_eq!(raw[0], 0x5A);
            assert_eq!(&raw[17..], &[0x5A; 7]);
            let hs = unaligned_s.read_unaligned();
            let hdc_s = unaligned_dc.read_unaligned();
            assert_ne!(hs, 0);
            assert_ne!(hdc_s, 0);

            // Invalid DC / invalid sprite handle errors on Notify and Destroy.
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(0, hs),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(bm, hs),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(info_dc, hs),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(disp, 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtGdiDdDestroyFullscreenSprite(0, hs),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGdiDdDestroyFullscreenSprite(info_dc, hs),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGdiDdDestroyFullscreenSprite(disp, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(teb::last_error(), 0x5678);

            assert_eq!(NtGdiDdDestroyFullscreenSprite(disp, hs), STATUS_SUCCESS);
            assert_eq!(DeleteDC(hdc_s), TRUE);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(compat_disp), TRUE);
            assert_eq!(DeleteDC(mem_dc), TRUE);
            assert_eq!(DeleteDC(info_dc), TRUE);
            assert_eq!(DeleteDC(disp), TRUE);
            assert_eq!(sprite_stats(), (0, 0, 0));
        }
    }

    #[test]
    fn multiple_sprites_z_order_clipping_and_bounded_resources() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mon = primary_monitor_rect();
            let disp = CreateDCA(b"DISPLAY\0".as_ptr().cast(), null(), null(), null());
            assert_ne!(disp, 0);

            // Two sprites: newer composites above older, with newer's color key revealing older.
            let (mut s1, mut dc1) = (0usize, 0usize);
            let (mut s2, mut dc2) = (0usize, 0usize);
            assert_eq!(
                NtGdiDdCreateFullscreenSprite(disp, 0x00FF_00FF, &mut s1, &mut dc1),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDdCreateFullscreenSprite(disp, 0x0000_FFFF, &mut s2, &mut dc2),
                STATUS_SUCCESS
            );
            assert_eq!(SetPixel(dc1, 1, 1, 0x0010_2030), 0x0010_2030);
            assert_eq!(SetPixel(dc1, 2, 1, 0x0040_5060), 0x0040_5060);
            assert_eq!(SetPixel(dc2, 2, 1, 0x0070_8090), 0x0070_8090);
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(disp, s1),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDdNotifyFullscreenSpriteUpdate(disp, s2),
                STATUS_SUCCESS
            );

            let bg = [0x01, 0x02, 0x03, 0xFF];
            let mut cap = make_bgra_canvas(4, 4, bg);
            compose_desktop_bgra(mon.left, mon.top, 4, 4, &mut cap);
            // (0,0) is key in both -> background; (1,1) is key in s2 -> s1 shows through;
            // (2,1) is opaque in both -> s2 wins on top.
            assert_eq!(pixel_at(&cap, 4, 0, 0), bg);
            assert_eq!(pixel_at(&cap, 4, 1, 1), [0x10, 0x20, 0x30, 0xFF]);
            assert_eq!(pixel_at(&cap, 4, 2, 1), [0x70, 0x80, 0x90, 0xFF]);

            // Out-of-bounds and partially overlapping capture rects clip safely.
            let mut oob = make_bgra_canvas(4, 4, bg);
            compose_desktop_bgra(mon.right + 100, mon.bottom + 100, 4, 4, &mut oob);
            assert_eq!(pixel_at(&oob, 4, 0, 0), bg);

            let mut shifted = make_bgra_canvas(4, 4, bg);
            compose_desktop_bgra(mon.left - 1, mon.top - 1, 4, 4, &mut shifted);
            assert_eq!(pixel_at(&shifted, 4, 0, 0), bg);
            assert_eq!(pixel_at(&shifted, 4, 2, 2), [0x10, 0x20, 0x30, 0xFF]);
            assert_eq!(pixel_at(&shifted, 4, 3, 2), [0x70, 0x80, 0x90, 0xFF]);

            assert_eq!(NtGdiDdDestroyFullscreenSprite(disp, s2), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDestroyFullscreenSprite(disp, s1), STATUS_SUCCESS);
            assert_eq!(DeleteDC(dc2), TRUE);
            assert_eq!(DeleteDC(dc1), TRUE);
            assert_eq!(sprite_stats(), (0, 0, 0));

            // Bounded resources: repeated creates must hit STATUS_NO_MEMORY and recover cleanly.
            let mut created: Vec<(usize, usize)> = Vec::new();
            let mut hit_cap = false;
            for _ in 0..=MAX_ACTIVE_SPRITES {
                let mut hs = 0x1111_2222usize;
                let mut hdc_s = 0x3333_4444usize;
                let st = NtGdiDdCreateFullscreenSprite(disp, 0, &mut hs, &mut hdc_s);
                if st == STATUS_SUCCESS {
                    created.push((hs, hdc_s));
                } else {
                    assert_eq!(st, STATUS_NO_MEMORY);
                    assert_eq!((hs, hdc_s), (0x1111_2222, 0x3333_4444));
                    hit_cap = true;
                    break;
                }
            }
            assert!(hit_cap);
            assert!(!created.is_empty());

            // Free one sprite + DC and verify capacity recovers immediately.
            let (first_s, first_dc) = created.pop().unwrap();
            assert_eq!(
                NtGdiDdDestroyFullscreenSprite(disp, first_s),
                STATUS_SUCCESS
            );
            assert_eq!(DeleteDC(first_dc), TRUE);

            let (mut recovered_s, mut recovered_dc) = (0usize, 0usize);
            assert_eq!(
                NtGdiDdCreateFullscreenSprite(disp, 0, &mut recovered_s, &mut recovered_dc),
                STATUS_SUCCESS
            );
            created.push((recovered_s, recovered_dc));

            for (hs, hdc_s) in created {
                assert_eq!(NtGdiDdDestroyFullscreenSprite(disp, hs), STATUS_SUCCESS);
                assert_eq!(DeleteDC(hdc_s), TRUE);
            }
            assert_eq!(DeleteDC(disp), TRUE);
            assert_eq!(sprite_stats(), (0, 0, 0));
        }
    }
}
