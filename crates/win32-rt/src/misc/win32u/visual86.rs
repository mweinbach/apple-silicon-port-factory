//! Guest-local visual identifier and point-based composition input sink syscalls
//! for `win32u.dll` (`win32u::visual86`).
//!
//! # Implemented exports (6 `win32u.dll` syscalls)
//! - `NtMapVisualRelativePoints(from: HANDLE, to: HANDLE, count: u32, src: *const f32, dst: *mut f32) -> BOOL`
//! - `NtUserAddVisualIdentifier(sink_handle: HANDLE, luid: *const u64) -> BOOL`
//! - `NtUserRemoveVisualIdentifier(luid: *const u64) -> BOOL`
//! - `NtUserMapPointsByVisualIdentifier(from_luid: *const u64, to_luid: *const u64, count: u32, src_points: *const f32, dst_points: *mut f32) -> BOOL`
//! - `NtUserCompositionInputSinkLuidFromPoint(flags: u32, pt: *const POINT, out_luid: *mut u64, out_hwnd: *mut HWND, out_transform: *mut f32) -> BOOL`
//! - `NtUserCompositionInputSinkViewInstanceIdFromPoint(pt: *const POINT, out_view_id: *mut u32) -> BOOL`
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! - Retail x64 `win32kbase.sys` (`10.0.26100.863`, `ImageBase 0x1c0000000`):
//!   - `NtUserAddVisualIdentifier` (`0x1d2640`, SEH filter `0x2555a6` -> `0x1024c4`,
//!     inner insert `0x24f404`): reads 8-byte `LUID` from `rdx` (unaligned
//!     allowed; fault -> `ERROR_NOACCESS`), resolves `rcx` via
//!     `CompositionInputObject::ResolveHandle` (`0xbef60`, failure ->
//!     `RtlNtStatusToDosError` -> `ERROR_INVALID_HANDLE`), rejects desktop LUID
//!     (`0x2219f0` -> `ERROR_ACCESS_DENIED`) and foreign owner process, inserts
//!     into the session visual-identifier hash table (`0x24f81c` duplicate ->
//!     `STATUS_INVALID_PARAMETER` -> `ERROR_INVALID_PARAMETER`), and retains a
//!     kernel reference (`ObReferenceObjectByPointer` at `0x24f734`).
//!   - `NtUserRemoveVisualIdentifier` (`0x1d5f10`, SEH filter `0x255839`, inner
//!     remove `0x24fa74`): reads 8-byte `LUID` from `rcx` (fault ->
//!     `ERROR_NOACCESS`), removes the entry and releases its sink reference
//!     (`0x24fc13`), or fails with `STATUS_NOT_FOUND` (`0x24fc40` ->
//!     `ERROR_NOT_FOUND` `1168`).
//!   - `NtUserMapPointsByVisualIdentifier` (`0x1d5930`, SEH filters `0x255907`/
//!     `0x255939`, core `0x1c8c1c`, table lookup `0x24f9b8`, `TransformPoint`
//!     `0x1c90e0`, `InverseTransformPoint` `0x1c8440` with singular fallback
//!     `0x2860e8` = `FLT_MAX`): 5 args `(from_luid, to_luid, count, src_points,
//!     dst_points)` operating on 8-byte `(f32, f32)` pairs. Checks
//!     `(count as u64) << 3 <= u32::MAX` (`ERROR_NOT_ENOUGH_MEMORY` `8`), returns
//!     `TRUE` immediately when `count == 0`, reads optional `from_luid`/`to_luid`
//!     (NULL = desktop/screen space), enforces 4-byte alignment and readability/
//!     writability on `src_points` and `dst_points` (`ERROR_NOACCESS`), resolves
//!     visual transforms (`STATUS_NOT_FOUND` -> `ERROR_NOT_FOUND`), applies
//!     projective forward `TransformPoint` for `from_luid` and projective
//!     `InverseTransformPoint` for `to_luid`, and supports aliasing (`src == dst`).
//! - Retail x64 `win32kfull.sys` (`10.0.26100.863`, `ImageBase 0x1c0000000`):
//!   - `NtUserCompositionInputSinkLuidFromPoint` (`0xba120`, helper `0xbbad8`,
//!     DWM check `0xbb520`, SEH filters `0x3312dc`/`0x331308`/`0x331334` ->
//!     `ERROR_INVALID_PARAMETER` `0x57` at `0xba1bc`/`0xba2a4`/`0xba37c`):
//!     5 args `(flags, pt, out_luid, out_hwnd, out_transform)`. Accepts only
//!     `flags == 0 || flags == 6` (`ERROR_INVALID_PARAMETER` otherwise), reads
//!     8-byte `POINT` from `pt`, probes required `out_luid` (8 bytes, 4-byte
//!     aligned), optional `out_hwnd` (8 bytes, 8-byte aligned; pre-zeroed), and
//!     optional `out_transform` (`0x40` bytes, 4-byte aligned; pre-zeroed). On
//!     hit writes sink `LUID`, hit `HWND`, and `0x40`-byte 4x4 `f32` transform;
//!     on miss returns `FALSE` preserving `LastError`.
//!   - `NtUserCompositionInputSinkViewInstanceIdFromPoint` (`0x260ab0`, helper
//!     `0xbbad8`, SEH filters `0x335d10` -> `ERROR_INVALID_PARAMETER`, `0x335d3c`
//!     -> `ERROR_NOACCESS`): 2 args `(pt, out_view_id)`. Reads 8-byte `POINT`
//!     from `pt`; on miss returns `FALSE` without probing `out_view_id` and
//!     preserving `LastError`; on hit writes 4-byte `view_id` (fault ->
//!     `ERROR_NOACCESS`).
//! - Retail x64 `user32.dll` (`10.0.26100.712`, `ImageBase 0x180000000`):
//!   `AddVisualIdentifier` (`0x73280`), `RemoveVisualIdentifier` (`0x74230`),
//!   `MapPointsByVisualIdentifier` (`0x73e70`), ordinal `#2550` (`0x733b0`), and
//!   ordinal `#2610` (`0x733c0`) tail-jump directly to the five `win32u.dll`
//!   syscalls above.
//! - Retail x64 `win32u.dll` (`10.0.26100.863`, `ImageBase 0x180000000`):
//!   confirms syscall stubs `0x86f0` (`0x13a4`), `0xb5f0` (`0x151c`), `0xab10`
//!   (`0x14c5`), `0x8ad0` (`0x13c3`), `0x8af0` (`0x13c4`).
//!
//! # Intentionally omitted (`NtUserGetDesktopVisualTransform`)
//! - `NtUserGetDesktopVisualTransform` (`win32u.dll` `0x97d0`, syscall `0x142b`)
//!   is NOT implemented here: it is absent from all inspected retail
//!   `win32kbase.sys` (`17763.802`, `26100.863`) and `win32kfull.sys`
//!   (`14393.1480`, `26100.863`, `26100.7019`, `28000.1761`) export tables, has
//!   no call site or binary handler in the reference set, and has no corroborated
//!   Win64 parameter count or struct ABI.
//!
//! # Documented limits
//! - Single-process, guest-local visual table and hit-testing: point queries
//!   resolve live guest windows via `user32::window::WindowFromPoint` and match
//!   registered `CompositionInputSink` bindings (including ancestor windows along
//!   `GA_PARENT`), composing each sink's base 4x4 transform with the bound
//!   window's live screen-space origin (`window_rect_screen`). There is no
//!   external `dwm.exe` compositor session.

use super::sink68::{resolve_sink_handle, CompositionInputSinkObject};
use crate::kernel32::memory;
use crate::ntdll;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, HWND, TRUE};
use crate::user32::{window, POINT};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};

const COMPOSITION_TRANSFORM_SIZE: usize = 0x40;

const GA_PARENT: u32 = 1;
const MAX_ANCESTOR_DEPTH: usize = 64;

struct VisualEntry {
    sink: Arc<CompositionInputSinkObject>,
    seq: u64,
}

#[derive(Default)]
struct VisualState {
    next_seq: u64,
    by_visual_luid: HashMap<u64, VisualEntry>,
}

static VISUAL_STATE: LazyLock<Mutex<VisualState>> =
    LazyLock::new(|| Mutex::new(VisualState::default()));

fn encode_transform(m: &[f32; 16]) -> [u8; COMPOSITION_TRANSFORM_SIZE] {
    let mut out = [0u8; COMPOSITION_TRANSFORM_SIZE];
    for (i, &val) in m.iter().enumerate() {
        let off = i * 4;
        out[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }
    out
}

/// Composes a row-major 4x4 transform `base` with a 2D translation `(tx, ty)`:
/// `[x, y, 0, 1] * (base * T(tx, ty))`.
fn compose_translation(base: &[f32; 16], tx: f32, ty: f32) -> [f32; 16] {
    let mut out = *base;
    for row in 0..4 {
        let idx = row * 4;
        let w = base[idx + 3];
        out[idx] = base[idx] + w * tx;
        out[idx + 1] = base[idx + 1] + w * ty;
    }
    out
}

/// Matches `win32kbase!TransformPoint` (`0x1c90e0`): projective 2D row-vector
/// multiply `[x, y, 0, 1] * m` with perspective divide by `w`.
fn transform_point(pt: [f32; 2], m: &[f32; 16]) -> [f32; 2] {
    let x = pt[0];
    let y = pt[1];
    let w = x * m[3] + y * m[7] + m[15];
    let nx = (x * m[0] + y * m[4] + m[12]) / w;
    let ny = (x * m[1] + y * m[5] + m[13]) / w;
    [nx, ny]
}

/// Matches `win32kbase!InverseTransformPoint` (`0x1c8440`): solves
/// `TransformPoint((u, v), m) == (x, y)` via 2x2 Cramer's rule, returning
/// `(f32::MAX, f32::MAX)` (`0x2860e8`) when the determinant is zero.
fn inverse_transform_point(pt: [f32; 2], m: &[f32; 16]) -> [f32; 2] {
    let x = pt[0];
    let y = pt[1];
    let a = x * m[3] - m[0];
    let b = x * m[7] - m[4];
    let c = y * m[3] - m[1];
    let d = y * m[7] - m[5];
    let ad = a * d;
    let bc = b * c;
    if ad == bc {
        return [f32::MAX, f32::MAX];
    }
    let det = ad - bc;
    let e = x * m[15] - m[12];
    let f = y * m[15] - m[13];
    let u = (f * b - e * d) / det;
    let v = (e * c - f * a) / det;
    [u, v]
}

fn window_transform(
    base: &[f32; 16],
    hwnd: usize,
    expected: &Weak<window::Window>,
) -> Option<[f32; 16]> {
    let win = expected.upgrade()?;
    let rect = window::window_rect_screen(hwnd)?;
    if !Arc::ptr_eq(&win, &window::get(hwnd)?) || win.data().destroying {
        return None;
    }
    Some(compose_translation(base, rect.left as f32, rect.top as f32))
}

pub(super) fn sink_screen_transform(sink: &CompositionInputSinkObject) -> [f32; 16] {
    let transform = sink.transform();
    sink.windows()
        .find_map(|(hwnd, expected)| window_transform(&transform, hwnd, &expected))
        .unwrap_or(transform)
}

unsafe fn read_guest_u64(ptr: *const u64) -> Option<u64> {
    if ptr.is_null() || !memory::guest_io_accessible(ptr as usize, 8, false) {
        return None;
    }
    let mut buf = [0u8; 8];
    if memory::read_guest_io_bytes(ptr.cast(), &mut buf).is_err() {
        return None;
    }
    Some(u64::from_le_bytes(buf))
}

unsafe fn read_guest_point(ptr: *const POINT) -> Option<POINT> {
    if ptr.is_null() || !memory::guest_io_accessible(ptr as usize, 8, false) {
        return None;
    }
    let mut buf = [0u8; 8];
    if memory::read_guest_io_bytes(ptr.cast(), &mut buf).is_err() {
        return None;
    }
    let x = i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let y = i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    Some(POINT { x, y })
}

struct HitSink {
    sink_luid: u64,
    view_id: u32,
    hwnd: HWND,
    transform: [f32; 16],
}

/// Resolves the live composition input sink at screen point `pt` via real
/// `WindowFromPoint` hit-testing (never holding `VISUAL_STATE` while guest
/// `WM_NCHITTEST` may run), walking up `GA_PARENT` until a bound sink matches.
unsafe fn hit_test_sink_at_point(pt: POINT) -> Option<HitSink> {
    let hit = window::WindowFromPoint(pt) as usize;
    let desktop = window::GetDesktopWindow() as usize;
    if hit == 0 || hit == desktop {
        return None;
    }

    let mut chain = Vec::with_capacity(8);
    let mut cur = hit;
    for _ in 0..MAX_ANCESTOR_DEPTH {
        if cur == 0 || cur == desktop || chain.contains(&cur) {
            break;
        }
        chain.push(cur);
        let parent = window::GetAncestor(cur as HWND, GA_PARENT) as usize;
        if parent == 0 || parent == desktop || parent == cur {
            break;
        }
        cur = parent;
    }

    let mut candidates = {
        let state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for entry in state.by_visual_luid.values() {
            for (hwnd, weak) in entry.sink.windows() {
                if let Some(depth) = chain.iter().position(|&cand| cand == hwnd) {
                    out.push((depth, entry.seq, entry.sink.clone(), hwnd, weak));
                }
            }
        }
        out
    };
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));

    for (_, _, sink, cand_hwnd, weak) in candidates {
        let Some(transform) = window_transform(&sink.transform(), cand_hwnd, &weak) else {
            continue;
        };
        return Some(HitSink {
            sink_luid: sink.luid,
            view_id: sink.view_id,
            hwnd: cand_hwnd as HWND,
            transform,
        });
    }
    None
}

/// Associates a caller-supplied 64-bit visual identifier `LUID` with a live
/// `CompositionInputSink` handle (`win32kbase.sys` `0x1d2640`).
pub unsafe extern "win64" fn NtUserAddVisualIdentifier(
    sink_handle: HANDLE,
    luid: *const u64,
) -> BOOL {
    let Some(vis_luid) = read_guest_u64(luid) else {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    };

    // Resolve once: a concurrent close and handle reuse must not mix sinks.
    let sink = match resolve_sink_handle(sink_handle) {
        Ok(sink) => sink,
        Err(status) => {
            teb::set_last_error(ntdll::RtlNtStatusToDosError(status));
            return FALSE;
        }
    };
    let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if state.by_visual_luid.contains_key(&vis_luid) {
        drop(state);
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    state.next_seq = state.next_seq.wrapping_add(1).max(1);
    let seq = state.next_seq;
    state.by_visual_luid.insert(vis_luid, VisualEntry { sink, seq });
    TRUE
}

/// Removes a registered visual identifier `LUID` and releases its retained
/// `CompositionInputSink` reference (`win32kbase.sys` `0x1d5f10`).
pub unsafe extern "win64" fn NtUserRemoveVisualIdentifier(luid: *const u64) -> BOOL {
    let Some(vis_luid) = read_guest_u64(luid) else {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    };

    let removed = {
        let mut state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.by_visual_luid.remove(&vis_luid)
    };
    if removed.is_none() {
        teb::set_last_error(err::ERROR_NOT_FOUND);
        return FALSE;
    }
    TRUE
}

/// Maps `count` 2D single-precision float points (`[f32; 2]`) from optional
/// visual `from_luid` (NULL = desktop/screen space) into optional visual
/// `to_luid` (NULL = desktop/screen space) (`win32kbase.sys` `0x1d5930`).
pub unsafe extern "win64" fn NtUserMapPointsByVisualIdentifier(
    from_luid: *const u64,
    to_luid: *const u64,
    count: u32,
    src_points: *const f32,
    dst_points: *mut f32,
) -> BOOL {
    map_points(Spaces::Visuals(from_luid, to_luid), count, src_points, dst_points)
}

/// Win64 win32kbase 26100.863, 0x1c9160 -> KernelMapVisualRelativePoint
/// (0x1c87d4). These are sink handles, not visual LUIDs or HWNDs.
pub unsafe extern "win64" fn NtMapVisualRelativePoints(
    from: HANDLE,
    to: HANDLE,
    count: u32,
    src_points: *const f32,
    dst_points: *mut f32,
) -> BOOL {
    map_points(Spaces::Handles(from, to), count, src_points, dst_points)
}

enum Spaces {
    Visuals(*const u64, *const u64),
    Handles(HANDLE, HANDLE),
}

type Sink = Option<Arc<CompositionInputSinkObject>>;

fn map_handles(from: HANDLE, to: HANDLE) -> Result<(Sink, Sink), u32> {
    let resolve = |h: HANDLE| {
        if h.is_null() || h as usize == usize::MAX {
            Ok(None)
        } else {
            resolve_sink_handle(h)
                .map(Some)
                .map_err(|status| unsafe { ntdll::RtlNtStatusToDosError(status) })
        }
    };
    let first = resolve(from)?;
    let second = if from == to { first.clone() } else { resolve(to)? };
    Ok((first, second))
}

unsafe fn map_points(
    spaces: Spaces,
    count: u32,
    src_points: *const f32,
    dst_points: *mut f32,
) -> BOOL {
    let byte_len_u64 = (count as u64) << 3;
    if byte_len_u64 > 16 * 1024 * 1024 {
        teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    let byte_len = byte_len_u64 as usize;
    if byte_len == 0 {
        return TRUE;
    }

    let mut ids = [None; 2];
    let valid_dst = || !dst_points.is_null()
        && (dst_points as usize) & 3 == 0
        && memory::guest_io_accessible(dst_points as usize, byte_len, true);
    if let Spaces::Visuals(from, to) = spaces {
        for (id, ptr) in ids.iter_mut().zip([from, to]) {
            if !ptr.is_null() {
                *id = read_guest_u64(ptr);
                if id.is_none() {
                    teb::set_last_error(err::ERROR_NOACCESS);
                    return FALSE;
                }
            }
        }
    } else if !valid_dst() {
        // Handle-based mapping probes both arrays before handle resolution.
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }

    // win32kbase!0x1d5ac5..0x1d5ad5 enforces 4-byte alignment on native x64.
    if src_points.is_null()
        || (src_points as usize) & 3 != 0
        || !memory::guest_io_accessible(src_points as usize, byte_len, false)
    {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    let mut src_bytes = vec![0u8; byte_len];
    if memory::read_guest_io_bytes(src_points.cast(), &mut src_bytes).is_err() {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }

    let (from, to) = match spaces {
        Spaces::Handles(from, to) => match map_handles(from, to) {
            Ok(pair) => pair,
            Err(error) => {
                teb::set_last_error(error);
                return FALSE;
            }
        },
        Spaces::Visuals(..) => {
            let state = VISUAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
            let [from, to] = ids.map(|id| {
                id.and_then(|key| state.by_visual_luid.get(&key).map(|e| e.sink.clone()))
            });
            if (ids[0].is_some() && from.is_none()) || (ids[1].is_some() && to.is_none()) {
                teb::set_last_error(err::ERROR_NOT_FOUND);
                return FALSE;
            }
            (from, to)
        }
    };
    // Use one snapshot for aliases, including two different handles or
    // visual identifiers referring to the same moving window.
    let from_mat = from.as_deref().map(sink_screen_transform);
    let to_mat = match (&from, &to) {
        (Some(a), Some(b)) if Arc::ptr_eq(a, b) => from_mat,
        _ => to.as_deref().map(sink_screen_transform),
    };
    for bytes in src_bytes.chunks_exact_mut(8) {
        let mut pt = [
            f32::from_le_bytes(bytes[..4].try_into().unwrap()),
            f32::from_le_bytes(bytes[4..].try_into().unwrap()),
        ];
        if let Some(ref m) = from_mat {
            pt = transform_point(pt, m);
        }
        if let Some(ref m) = to_mat {
            pt = inverse_transform_point(pt, m);
        }
        bytes[..4].copy_from_slice(&pt[0].to_le_bytes());
        bytes[4..].copy_from_slice(&pt[1].to_le_bytes());
    }

    // win32kbase!0x1d5bb1..0x1d5bc0 ProbeForWrite(dst_points, byte_len, 4).
    if !valid_dst() || memory::write_guest_io_bytes(dst_points.cast(), &src_bytes).is_err()
    {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    TRUE
}

/// Hit-tests screen point `pt` for a bound `CompositionInputSink`, returning
/// its `LUID`, optional target `HWND`, and optional `0x40`-byte 4x4 transform
/// (`win32kfull.sys` `0xba120`).
pub unsafe extern "win64" fn NtUserCompositionInputSinkLuidFromPoint(
    flags: u32,
    pt: *const POINT,
    out_luid: *mut u64,
    out_hwnd: *mut HWND,
    out_transform: *mut f32,
) -> BOOL {
    if flags != 0 && flags != 6 {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(screen_pt) = read_guest_point(pt) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    // win32kfull!0xba1e5..0xba29e probes required out_luid (4-byte aligned),
    // optional out_hwnd (8-byte aligned, pre-zeroed), and optional out_transform
    // (4-byte aligned, pre-zeroed) before hit-testing, mapping faults to 0x57.
    if out_luid.is_null()
        || (out_luid as usize) & 3 != 0
        || !memory::guest_io_accessible(out_luid as usize, 8, true)
    {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !out_hwnd.is_null() {
        if (out_hwnd as usize) & 7 != 0
            || !memory::guest_io_accessible(out_hwnd as usize, std::mem::size_of::<HWND>(), true)
            || memory::write_guest_io_bytes(out_hwnd.cast(), &0u64.to_le_bytes()).is_err()
        {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    if !out_transform.is_null() {
        let zeros = [0u8; COMPOSITION_TRANSFORM_SIZE];
        if (out_transform as usize) & 3 != 0
            || !memory::guest_io_accessible(out_transform as usize, COMPOSITION_TRANSFORM_SIZE, true)
            || memory::write_guest_io_bytes(out_transform.cast(), &zeros).is_err()
        {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }

    let Some(hit) = hit_test_sink_at_point(screen_pt) else {
        return FALSE;
    };

    if memory::write_guest_io_bytes(out_luid.cast(), &hit.sink_luid.to_le_bytes()).is_err() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !out_hwnd.is_null() {
        let raw_hwnd = (hit.hwnd as usize as u64).to_le_bytes();
        if memory::write_guest_io_bytes(out_hwnd.cast(), &raw_hwnd).is_err() {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    if !out_transform.is_null() {
        let mat_bytes = encode_transform(&hit.transform);
        if memory::write_guest_io_bytes(out_transform.cast(), &mat_bytes).is_err() {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }
    TRUE
}

/// Hit-tests screen point `pt` for a bound `CompositionInputSink` and writes
/// its 4-byte `ViewInstanceId` to `out_view_id` (`win32kfull.sys` `0x260ab0`).
pub unsafe extern "win64" fn NtUserCompositionInputSinkViewInstanceIdFromPoint(
    pt: *const POINT,
    out_view_id: *mut u32,
) -> BOOL {
    let Some(screen_pt) = read_guest_point(pt) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    let Some(hit) = hit_test_sink_at_point(screen_pt) else {
        return FALSE;
    };

    if out_view_id.is_null()
        || !memory::guest_io_accessible(out_view_id as usize, 4, true)
        || memory::write_guest_io_bytes(out_view_id.cast(), &hit.view_id.to_le_bytes()).is_err()
    {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::STATUS_SUCCESS;
    const CIQ_WINDOW: u32 = 2;
    use crate::kernel32::threads::{CloseHandle, CreateEventW};
    use crate::misc::win32u::sink68::{
        NtCloseCompositionInputSink, NtCreateCompositionInputSink,
        NtCreateImplicitCompositionInputSink, NtQueryCompositionInputSinkLuid,
    };
    use crate::types::LPCWSTR;
    use crate::user32::{class, cursor, ws, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    const COMPOSITION_INPUT_SINK_V3_SIZE: usize = 0x128;
    const COMPOSITION_INPUT_SINK_V1_SIZE: usize = 0xe8;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str, parent: HWND, style: u32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            x,
            y,
            w,
            h,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null(), "CreateWindowExW failed for {name}");
        hwnd
    }

    unsafe fn make_sink(hwnd: HWND, view_id: u32, implicit: bool) -> (HANDLE, u64) {
        let mut h: HANDLE = null_mut();
        if implicit {
            let mut v1 = [0u8; COMPOSITION_INPUT_SINK_V1_SIZE];
            v1[0x00..0x04].copy_from_slice(&(COMPOSITION_INPUT_SINK_V1_SIZE as u32).to_le_bytes());
            v1[0x04..0x08].copy_from_slice(&view_id.to_le_bytes());
            if !hwnd.is_null() {
                v1[0x08..0x0c].copy_from_slice(&CIQ_WINDOW.to_le_bytes());
                v1[0x10..0x18].copy_from_slice(&(hwnd as usize as u64).to_le_bytes());
            }
            assert_eq!(NtCreateImplicitCompositionInputSink(v1.as_ptr(), &mut h), STATUS_SUCCESS);
        } else {
            let mut v3 = [0u8; COMPOSITION_INPUT_SINK_V3_SIZE];
            v3[0x00..0x04].copy_from_slice(&(COMPOSITION_INPUT_SINK_V3_SIZE as u32).to_le_bytes());
            v3[0x04..0x08].copy_from_slice(&view_id.to_le_bytes());
            if !hwnd.is_null() {
                v3[0x08..0x0c].copy_from_slice(&CIQ_WINDOW.to_le_bytes());
                v3[0x10..0x18].copy_from_slice(&(hwnd as usize as u64).to_le_bytes());
            }
            assert_eq!(NtCreateCompositionInputSink(v3.as_ptr(), &mut h), STATUS_SUCCESS);
        }
        assert!(!h.is_null());
        let mut luid = 0u64;
        assert_eq!(NtQueryCompositionInputSinkLuid(h, &mut luid), STATUS_SUCCESS);
        assert_ne!(luid, 0);
        (h, luid)
    }

    #[test]
    fn replacing_drop_target_moves_registered_visual_and_handle_mapping_together() {
        use crate::misc::win32u::sink68::{NtCompositionSetDropTarget, NtDuplicateCompositionInputSink};
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let a = make_window("drop_a", null_mut(), ws::POPUP | ws::VISIBLE, 22, 44, 60, 60);
            let b = make_window("drop_b", null_mut(), ws::POPUP | ws::VISIBLE, 240, 90, 60, 60);
            let (sink, id) = make_sink(null_mut(), 19, true);
            let mut dup = null_mut();
            assert_eq!(NtDuplicateCompositionInputSink(sink, &mut dup), STATUS_SUCCESS);
            assert_eq!(NtUserAddVisualIdentifier(sink, &id), TRUE);
            let mut queue = [0u8; 0x39];
            queue[1..5].copy_from_slice(&CIQ_WINDOW.to_le_bytes());
            let mut luid = [0xcc; 10];
            let pt = [1.25_f32, 2.5];
            let mut out = [0.0; 2];
            for (hwnd, origin) in [(a, [22.0, 44.0]), (b, [240.0, 90.0])] {
                queue[9..17].copy_from_slice(&(hwnd as usize).to_le_bytes());
                assert_eq!(
                    NtCompositionSetDropTarget(dup, queue.as_ptr().add(1), luid.as_mut_ptr().add(1).cast()),
                    STATUS_SUCCESS
                );
                assert_eq!(&luid[1..9], &id.to_le_bytes());
                assert_eq!((luid[0], luid[9]), (0xcc, 0xcc));
                assert_eq!(NtMapVisualRelativePoints(sink, null_mut(), 1, pt.as_ptr(), out.as_mut_ptr()), TRUE);
                assert_eq!(out, [pt[0] + origin[0], pt[1] + origin[1]]);
                assert_eq!(NtUserMapPointsByVisualIdentifier(null(), &id, 1, out.as_ptr(), out.as_mut_ptr()), TRUE);
                assert_eq!(out, pt);
            }
            assert!(hit_test_sink_at_point(POINT { x: 30, y: 50 }).is_none());
            assert_eq!(hit_test_sink_at_point(POINT { x: 250, y: 100 }).unwrap().sink_luid, id);
            let retained = window::get(b as usize).unwrap();
            assert_eq!(window::DestroyWindow(b), TRUE);
            assert_eq!(NtMapVisualRelativePoints(sink, null_mut(), 1, pt.as_ptr(), out.as_mut_ptr()), TRUE);
            assert_eq!(out, pt);
            drop(retained);
            assert_eq!(NtUserRemoveVisualIdentifier(&id), TRUE);
            assert_eq!(NtCloseCompositionInputSink(dup), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(sink), STATUS_SUCCESS);
            assert_eq!(window::DestroyWindow(a), TRUE);
        }
    }

    #[test]
    fn projective_transform_and_inverse_match_win32kbase_formulas_and_singular_fallback() {
        // Non-trivial projective matrix with scale, shear, translation, and perspective.
        let m: [f32; 16] = [
            2.0, 0.5, 0.0, 0.01, //
            -0.25, 1.5, 0.0, 0.02, //
            0.0, 0.0, 1.0, 0.0, //
            12.0, -7.0, 0.0, 1.0,
        ];
        let src = [4.0f32, -6.0f32];
        let fwd = transform_point(src, &m);
        let expected_w = 4.0 * 0.01 + (-6.0) * 0.02 + 1.0;
        let expected_x = (4.0 * 2.0 + (-6.0) * (-0.25) + 12.0) / expected_w;
        let expected_y = (4.0 * 0.5 + (-6.0) * 1.5 - 7.0) / expected_w;
        assert!((fwd[0] - expected_x).abs() < 1e-5);
        assert!((fwd[1] - expected_y).abs() < 1e-5);

        let inv = inverse_transform_point(fwd, &m);
        assert!((inv[0] - src[0]).abs() < 1e-4, "inv.x={} src.x={}", inv[0], src[0]);
        assert!((inv[1] - src[1]).abs() < 1e-4, "inv.y={} src.y={}", inv[1], src[1]);

        // Singular matrix (zero linear rows) -> FLT_MAX pair per win32kbase!0x1c84bd.
        let singular = [0.0f32; 16];
        assert_eq!(inverse_transform_point([1.0, 2.0], &singular), [f32::MAX, f32::MAX]);
    }

    #[test]
    fn visual_identifier_lifecycle_point_mapping_hit_testing_and_teardown() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w1 = make_window("vis86_w1", null_mut(), ws::POPUP | ws::VISIBLE, 60, 80, 140, 100);
            let child = make_window("vis86_child", w1, ws::CHILD | ws::VISIBLE, 20, 15, 60, 40);
            assert!(!child.is_null());
            let w2 = make_window("vis86_w2", null_mut(), ws::POPUP | ws::VISIBLE, 260, 120, 120, 90);
            let w_hidden = make_window("vis86_hidden", null_mut(), ws::POPUP, 420, 80, 100, 100);

            let (s1, s1_luid) = make_sink(w1, 0x101, false);
            let (s2, s2_luid) = make_sink(w2, 0x202, true);
            assert_ne!(s2_luid, 0);
            let (s_hid, s_hid_luid) = make_sink(w_hidden, 0x303, false);

            let vis1 = s1_luid;
            let vis2 = 0x8600_0002_0000_0002u64;
            let vis_hid = s_hid_luid;

            // Register visual identifiers; LastError preserved on success.
            teb::set_last_error(0x8600_1111);
            assert_eq!(NtUserAddVisualIdentifier(s1, &vis1), TRUE);
            assert_eq!(NtUserAddVisualIdentifier(s2, &vis2), TRUE);
            assert_eq!(NtUserAddVisualIdentifier(s_hid, &vis_hid), TRUE);
            assert_eq!(teb::last_error(), 0x8600_1111);

            // Duplicate registration rejected with ERROR_INVALID_PARAMETER.
            assert_eq!(NtUserAddVisualIdentifier(s1, &vis1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Closing the user handle retains the kernel sink reference while registered.
            assert_eq!(NtCloseCompositionInputSink(s1), STATUS_SUCCESS);
            assert_eq!(NtUserAddVisualIdentifier(s1, &0x8600_9999u64), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // MapPointsByVisualIdentifier: local -> desktop, desktop -> local, visual1 -> visual2.
            let src = [10.5f32, 20.25f32, 0.0f32, 0.0f32];
            let mut dst = [0.0f32; 4];
            teb::set_last_error(0x8600_2222);
            assert_eq!(
                NtUserMapPointsByVisualIdentifier(&vis1, null(), 2, src.as_ptr(), dst.as_mut_ptr()),
                TRUE
            );
            assert_eq!(dst, [70.5, 100.25, 60.0, 80.0]);
            assert_eq!(teb::last_error(), 0x8600_2222);

            // In-place aliasing (desktop -> visual1).
            assert_eq!(
                NtUserMapPointsByVisualIdentifier(null(), &vis1, 2, dst.as_ptr(), dst.as_mut_ptr()),
                TRUE
            );
            assert_eq!(dst, src);

            // Cross-visual mapping (visual1 -> visual2).
            assert_eq!(
                NtUserMapPointsByVisualIdentifier(&vis1, &vis2, 2, src.as_ptr(), dst.as_mut_ptr()),
                TRUE
            );
            assert_eq!(dst, [70.5 - 260.0, 100.25 - 120.0, 60.0 - 260.0, 80.0 - 120.0]);

            // Hit-testing on w1 directly and on child (resolving ancestor w1) with flags 0 & 6.
            let pt_w1 = POINT { x: 70, y: 90 };
            let pt_child = POINT { x: 95, y: 110 };
            let mut out_luid = 0u64;
            let mut out_hwnd: HWND = null_mut();
            let mut out_xform = [0.0f32; 16];
            teb::set_last_error(0x8600_3333);
            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(
                    0,
                    &pt_w1,
                    &mut out_luid,
                    &mut out_hwnd,
                    out_xform.as_mut_ptr()
                ),
                TRUE
            );
            assert_eq!(out_luid, s1_luid);
            assert_eq!(out_hwnd, w1);
            assert_eq!((out_xform[0], out_xform[5], out_xform[12], out_xform[13], out_xform[15]), (1.0, 1.0, 60.0, 80.0, 1.0));
            assert_eq!(teb::last_error(), 0x8600_3333);

            out_luid = 0;
            out_hwnd = null_mut();
            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(
                    6,
                    &pt_child,
                    &mut out_luid,
                    &mut out_hwnd,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(out_luid, s1_luid);
            assert_eq!(out_hwnd, w1);

            let mut view_id = 0u32;
            assert_eq!(
                NtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_child, &mut view_id),
                TRUE
            );
            assert_eq!(view_id, 0x101);

            // Moving w1 immediately updates both MapPoints and LuidFromPoint transforms.
            assert_eq!(window::MoveWindow(w1, 140, 110, 140, 100, FALSE), TRUE);
            let pt_moved = POINT { x: 155, y: 125 };
            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(
                    0,
                    &pt_moved,
                    &mut out_luid,
                    &mut out_hwnd,
                    out_xform.as_mut_ptr()
                ),
                TRUE
            );
            assert_eq!(out_luid, s1_luid);
            assert_eq!(out_hwnd, w1);
            assert_eq!((out_xform[12], out_xform[13]), (140.0, 110.0));
            assert_eq!(
                NtUserMapPointsByVisualIdentifier(&vis1, null(), 1, src.as_ptr(), dst.as_mut_ptr()),
                TRUE
            );
            assert_eq!((dst[0], dst[1]), (150.5, 130.25));

            // Hidden window must not hit-test; miss zeroes out_hwnd/out_transform and preserves out_luid & LastError.
            let pt_hidden = POINT { x: 450, y: 120 };
            out_luid = 0xfeed_face_u64;
            out_hwnd = w1;
            out_xform.fill(9.0);
            teb::set_last_error(0x8600_4444);
            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(
                    0,
                    &pt_hidden,
                    &mut out_luid,
                    &mut out_hwnd,
                    out_xform.as_mut_ptr()
                ),
                FALSE
            );
            assert_eq!(out_luid, 0xfeed_face_u64);
            assert!(out_hwnd.is_null());
            assert!(out_xform.iter().all(|&v| v == 0.0));
            assert_eq!(teb::last_error(), 0x8600_4444);

            // ViewInstanceIdFromPoint miss does not probe out_view_id and preserves LastError.
            assert_eq!(
                NtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_hidden, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x8600_4444);

            // Teardown: DestroyWindow retires queue identity even while a visual retains the sink.
            assert_eq!(window::DestroyWindow(w1), TRUE);
            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(0, &pt_moved, &mut out_luid, null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(
                NtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_moved, &mut view_id),
                FALSE
            );

            // Remove visual identifiers; second removal and subsequent mapping fail with ERROR_NOT_FOUND.
            assert_eq!(NtUserRemoveVisualIdentifier(&vis1), TRUE);
            assert_eq!(NtUserRemoveVisualIdentifier(&vis1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);
            assert_eq!(
                NtUserMapPointsByVisualIdentifier(&vis1, null(), 1, src.as_ptr(), dst.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            // Clean up remaining entries and windows.
            assert_eq!(NtUserRemoveVisualIdentifier(&vis2), TRUE);
            assert_eq!(NtUserRemoveVisualIdentifier(&vis_hid), TRUE);
            assert_eq!(NtCloseCompositionInputSink(s2), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(s_hid), STATUS_SUCCESS);
            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w_hidden), TRUE);
        }
    }

    #[test]
    fn negative_validation_alignment_readonly_pages_and_error_codes() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w = make_window("vis86_neg", null_mut(), ws::POPUP | ws::VISIBLE, 40, 40, 100, 100);
            let (sink, luid) = make_sink(w, 0x555, false);
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());

            // Bad handles & NULL luid pointer.
            assert_eq!(NtUserAddVisualIdentifier(sink, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(NtUserAddVisualIdentifier(ev, &luid), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(NtUserAddVisualIdentifier(null_mut(), &luid), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(NtUserRemoveVisualIdentifier(null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(NtUserAddVisualIdentifier(sink, &luid), TRUE);

            // MapPoints edge cases: count == 0 succeeds; overflow -> ERROR_NOT_ENOUGH_MEMORY;
            // misaligned or read-only buffers -> ERROR_NOACCESS.
            teb::set_last_error(0x8600_5555);
            assert_eq!(
                NtUserMapPointsByVisualIdentifier(null(), null(), 0, null(), null_mut()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x8600_5555);

            assert_eq!(
                NtUserMapPointsByVisualIdentifier(&luid, null(), 0x2000_0000, null(), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);

            let mut aligned_pts = [0u32; 4];
            let bad_ptr = aligned_pts.as_mut_ptr().cast::<u8>().add(1).cast::<f32>();
            let mut good = [1.0f32, 2.0f32];
            assert_eq!(
                NtUserMapPointsByVisualIdentifier(&luid, null(), 1, bad_ptr, good.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                NtUserMapPointsByVisualIdentifier(&luid, null(), 1, good.as_ptr(), bad_ptr),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Unaligned luid pointer for Add/Remove/Map and unaligned out_view_id succeed with guard bytes intact.
            let mut u_luid_buf = [0xa5u8; 10];
            let extra_luid = 0x8600_7777_1234_5678u64;
            u_luid_buf[1..9].copy_from_slice(&extra_luid.to_le_bytes());
            let u_luid_ptr = u_luid_buf.as_ptr().add(1).cast::<u64>();
            assert_eq!(NtUserAddVisualIdentifier(sink, u_luid_ptr), TRUE);
            assert_eq!(
                NtUserMapPointsByVisualIdentifier(u_luid_ptr, null(), 1, good.as_ptr(), good.as_mut_ptr()),
                TRUE
            );
            assert_eq!(good, [41.0, 42.0]);
            assert_eq!(NtUserRemoveVisualIdentifier(u_luid_ptr), TRUE);
            assert_eq!((u_luid_buf[0], u_luid_buf[9]), (0xa5, 0xa5));

            let pt_in = POINT { x: 60, y: 60 };
            let mut u_vid_buf = [0x5au8; 6];
            let u_vid_ptr = u_vid_buf.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                NtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_in, u_vid_ptr),
                TRUE
            );
            assert_eq!(u32::from_le_bytes([u_vid_buf[1], u_vid_buf[2], u_vid_buf[3], u_vid_buf[4]]), 0x555);
            assert_eq!((u_vid_buf[0], u_vid_buf[5]), (0x5a, 0x5a));

            let ro = memory::VirtualAlloc(null_mut(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!ro.is_null());
            let mut old = 0u32;
            assert_ne!(memory::VirtualProtect(ro, 0x1000, PAGE_READONLY, &mut old), 0);

            assert_eq!(
                NtUserMapPointsByVisualIdentifier(&luid, null(), 1, good.as_ptr(), ro.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // LuidFromPoint negative validation: bad flags, NULL pt, NULL/RO/misaligned outputs.
            let mut out_luid = 0u64;
            let mut out_hwnd: HWND = null_mut();
            let mut out_xform = [0.0f32; 16];
            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(1, &pt_in, &mut out_luid, &mut out_hwnd, out_xform.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(0, null(), &mut out_luid, null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(0, &pt_in, null_mut(), null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(0, &pt_in, ro.cast(), null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let mut aligned16 = [0u64; 3];
            let mis_hwnd = (aligned16.as_mut_ptr().cast::<u8>().add(4)).cast::<HWND>();
            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(0, &pt_in, &mut out_luid, mis_hwnd, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                NtUserCompositionInputSinkLuidFromPoint(0, &pt_in, &mut out_luid, null_mut(), ro.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // ViewInstanceIdFromPoint negative validation: NULL pt -> ERROR_INVALID_PARAMETER;
            // hit + NULL/RO out_view_id -> ERROR_NOACCESS.
            let mut vid = 0u32;
            assert_eq!(NtUserCompositionInputSinkViewInstanceIdFromPoint(null(), &mut vid), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(NtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_in, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(NtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_in, ro.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Cleanup.
            assert_eq!(NtUserRemoveVisualIdentifier(&luid), TRUE);
            assert_eq!(NtCloseCompositionInputSink(sink), STATUS_SUCCESS);
            assert_ne!(CloseHandle(ev), 0);
            assert_ne!(memory::VirtualFree(ro, 0, MEM_RELEASE), 0);
            assert_eq!(window::DestroyWindow(w), TRUE);
        }
    }
}
