//! Verified guest-local Win64 `win32u.dll` Screen Magnification kernel context
//! syscalls (`win32u::mag68`).
//!
//! # Implemented exports (3)
//! - `win32u!NtUserMagControl(action: u32, hwnd: HWND) -> BOOL`:
//!   manages per-thread refcounted magnification contexts (`action == 0`
//!   initialize/addref, `action == 1` release/destroy with full magnifier and
//!   desktop fullscreen-owner cleanup on last ref, `action == 2 | 3` accepted
//!   no-op control codes, `action >= 4` rejected with `ERROR_INVALID_PARAMETER`).
//! - `win32u!NtUserMagSetContextInformation(hwnd: HWND, info_class: u32, data: *const u8, size: u32) -> BOOL`:
//!   mutates guest-local magnification instances and desktop fullscreen / input
//!   transform state for verified info classes `0..=10` (excluding get-only
//!   class `8`), with checked unaligned guest I/O and retail Win32k error
//!   contracts.
//! - `win32u!NtUserMagGetContextInformation(hwnd: HWND, info_class: u32, data: *mut u8, size_ptr: *mut u32) -> BOOL`:
//!   queries verified info classes `2..=10` (excluding set-only classes `0..=1`)
//!   with exact buffer-size / `STATUS_INFO_LENGTH_MISMATCH` (`ERROR_BAD_LENGTH`)
//!   and `STATUS_INVALID_BUFFER_SIZE` (`ERROR_INVALID_USER_BUFFER`) validation.
//!
//! # Primary factual ABI & behavior evidence (static read-only binary inspection)
//! Verified against retail Windows 11 `26100.863` x64 `win32kfull.sys` and
//! `win32kbase.sys` (ImageBase `0x1c0000000`, `xcrun llvm-objdump -p/-d`) and
//! `db/wine12_exports.tsv`:
//! - `win32kfull.sys!NtUserMagControl` (`0x1c02480c0..0x1c0248179`, core
//!   `0x1c0248180..0x1c0248284`, lookup `0x1c01deba0`, cleanup
//!   `MagContextThreadCallout` `0x1c0282a10..0x1c0282c26`):
//!   - 2 args: `(u32 action /* ecx */, HWND hwnd /* rdx */) -> BOOL`.
//!   - `hwnd != NULL` validated via `ValidateHwnd` (`STATUS_INVALID_PARAMETER`);
//!     `action == 0` creates/increments per-thread context refcount (`+0x20`);
//!     `action == 1` decrements refcount (`STATUS_OBJECT_NAME_NOT_FOUND` ->
//!     `ERROR_FILE_NOT_FOUND` if missing) and destroys all owned magnifiers plus
//!     desktop fullscreen owners on 0; `action == 2 | 3` succeed; `>= 4` fails
//!     with `STATUS_INVALID_PARAMETER`.
//! - `win32kfull.sys!NtUserMagSetContextInformation` (`0x1c01dc8b0..0x1c01dd244`,
//!   core `0x1c01dddfc..0x1c01deb98`, input transform `0x1c0197470..0x1c019765d`,
//!   rect check `0x1c02b33b0` / `0x1c007f620`) and
//!   `NtUserMagGetContextInformation` (`0x1c01dd250..0x1c01dd6f2`, core
//!   `0x1c01dd6fc..0x1c01dddf4`, input transform getter `0x1c01dc85c`):
//!   - 4 args each: `(HWND, u32 info_class, *const/*mut u8 data, u32 size / *mut u32 size_ptr) -> BOOL`.
//!   - Special `HWND` `-3isize` (`0xFFFF_FFFF_FFFF_FFFD`) maps to the desktop
//!     fullscreen magnifier (`-1`); `NULL` maps to `0` (valid for class `4`).
//!   - `(info_class as i32) >= 11` fails with `STATUS_INVALID_INFO_CLASS` (`87`).
//!   - Missing thread context fails with `STATUS_DEVICE_NOT_READY` (`0xC00000A3`
//!     -> `ERROR_NOT_READY = 21`).
//!   - Short caller buffers fail with `STATUS_INVALID_BUFFER_SIZE` (`0xC0000206`
//!     -> `ERROR_INVALID_USER_BUFFER = 1784`); insufficient variable-list output
//!     buffers (classes `6`, `7`) fail with `STATUS_INFO_LENGTH_MISMATCH`
//!     (`0xC0000004` -> `ERROR_BAD_LENGTH = 24`).
//!   - Verified layouts & constants:
//!     - Class `0` / `1` (Create / Destroy): Set-only, `data == NULL`; Destroy
//!       revokes caller-owned desktop input transform and clears fullscreen owners.
//!     - Class `2` (Source rect): `RECT` (`0x10` B); Set is window-only, Get
//!       supports window or fullscreen (`desktop+0xd8` fallback to thread entry).
//!     - Class `3` (Transform): `[f64; 4]` (`0x20` B: `sx, sy, dx, dy`), default
//!       `(1.0, 1.0, 0.0, 0.0)` (`0x1c033e320`); fullscreen requires `sx == sy`
//!       (rejecting NaN/anisotropic) and enforces exclusive desktop owner (`+0xd8`).
//!     - Class `4` (Input transform): `src: RECT + dst: RECT + op: u32` (`0x24` B);
//!       Set ops `0` (install), `1` (update src+dst), `2` (update src only),
//!       `3` (revoke); non-empty `RECT` validation (`left < right && top < bottom`);
//!       Get writes `(src, dst, 0)` or fails with `STATUS_UNSUCCESSFUL` (`31`).
//!     - Class `5` (Color effect): `[[f32; 5]; 5]` (`0x64` B), default 5x5
//!       identity (`0x1c0347660`); fullscreen enforces exclusive desktop owner (`+0xe0`).
//!     - Class `6` (Filter list): `count1: u32, count2: u32, hwnds: [u64; n]`
//!       (`count1 <= 25`, `count2 <= 25`, `n <= 25`, Set min `0x10`, Get min `0x08`,
//!       max `0xD0`), window-only.
//!     - Class `7` (Clip/capture list): `count: u32, f1: u32, f2: u32, f3: u32,
//!       items: [[u8; 24]; count]` (`count <= 6`, min `0x10`, max `0xA0`), window-only.
//!     - Class `8` (Capture image): Get-only (`0x30` B), window-only; when
//!       `clip_count == 0`, returns zeroed section handle + class `7` header
//!       (`0x1c01dd95e`); when `clip_count > 0`, fails with `STATUS_UNSUCCESSFUL`
//!       (`31`) without an external DWM capture process (`0x1c01dd954`).
//!     - Class `9` (Image-filter active flag): `u32` (`0 | 1` only, `0x04` B), window-only.
//!     - Class `10` (Bitmap smoothing/quality): `u32` (`0x04` B), window or fullscreen.
//!
//! # Documented limits
//! - Guest-local only: maintains per-thread/desktop magnification state inside
//!   the guest runtime and consults `dwmapi::DwmIsCompositionEnabled` for local
//!   compositor availability, with zero host display, cursor, policy, or
//!   hardware mutations.
//! - Info class `8` with non-zero clip descriptors (`clip_count > 0`) requires
//!   an external `dwm.exe` capture process and `MmSectionObjectType` sharing;
//!   it honestly returns `ERROR_GEN_FAILURE` (`STATUS_UNSUCCESSFUL`), matching
//!   retail `win32kfull.sys` when `ReferenceDwmProcess`/`ReferenceDwmApiPort`
//!   is absent.
//!
//! # Audited candidates intentionally preserved as unresolved Wine 12 thunks
//! - `win32u!NtUserSetFullscreenMagnifierOffsetsDWMUpdated` (`win32kfull.sys`
//!   `0x1c02a5f40..0x1c02a5fb3`, helper `0x1c031412c..0x1c03141fd`): verified
//!   3-arg `(u32 /* ecx */, f32 /* xmm1 */, f32 /* xmm2 */) -> BOOL`, purely
//!   forwards LPC message `0x4000007C` to `dwm.exe` via `ReferenceDwmApiPort()`
//!   and stores no Win32k-readable state; implementing it without a DWM ALPC
//!   consumer would either be failure-only or fake success with unconsumed state.
//! - `win32u!NtUserSetMagnificationDesktopMagnifierOffsetsDWMUpdated`
//!   (`win32kfull.sys` `0x1c020f9d0..0x1c020f9d2`): ICF-folded with
//!   `ValidatetagWNDLayout` and `Is*Magnification*Supported` into
//!   `xor eax, eax; ret` (unprovable arity and pure failure-only stub).

use crate::kernel32::memory;
use crate::misc::dwmapi;
use crate::misc::magnification::MagColorEffect;
use crate::ntdll::{
    self, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::teb;
use crate::types::{BOOL, FALSE, HWND, NTSTATUS, S_OK, TRUE};
use crate::user32::{set_error, window, RECT};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Special `HWND` sentinel (`-3`) recognized by `NtUserMag{Get,Set}ContextInformation`
/// (`win32kfull.sys` `0x1c01dd2c6` / `0x1c01dc936`) for the desktop fullscreen magnifier.
const FULLSCREEN_MAGNIFIER_HWND: usize = (-3isize) as usize;

const STATUS_DEVICE_NOT_READY: NTSTATUS = 0xC000_00A3u32 as i32;
const STATUS_INVALID_BUFFER_SIZE: NTSTATUS = 0xC000_0206u32 as i32;
const ERROR_NOT_READY: u32 = 21;

const MAG_CONTROL_INITIALIZE: u32 = 0;
const MAG_CONTROL_UNINITIALIZE: u32 = 1;
const MAG_CONTROL_COMPAT_2: u32 = 2;
const MAG_CONTROL_COMPAT_3: u32 = 3;

const MAG_INFO_CREATE: u32 = 0;
const MAG_INFO_DESTROY: u32 = 1;
const MAG_INFO_SOURCE_RECT: u32 = 2;
const MAG_INFO_TRANSFORM: u32 = 3;
const MAG_INFO_INPUT_TRANSFORM: u32 = 4;
const MAG_INFO_COLOR_EFFECT: u32 = 5;
const MAG_INFO_FILTER_LIST: u32 = 6;
const MAG_INFO_CLIP_LIST: u32 = 7;
const MAG_INFO_CAPTURE_IMAGE: u32 = 8;
const MAG_INFO_USE_IMAGE_FILTER: u32 = 9;
const MAG_INFO_BITMAP_SMOOTHING: u32 = 10;
const MAG_INFO_CLASS_LIMIT: i32 = 11;

const SOURCE_RECT_SIZE: usize = 0x10;
const TRANSFORM_SIZE: usize = 0x20;
const INPUT_TRANSFORM_SIZE: usize = 0x24;
const COLOR_EFFECT_SIZE: usize = 0x64;
const FILTER_LIST_MIN_SET_SIZE: usize = 0x10;
const FILTER_LIST_MIN_GET_SIZE: usize = 0x08;
const FILTER_LIST_MAX_COUNT: u32 = 25;
const FILTER_LIST_MAX_SIZE: usize = 0xD0;
const CLIP_LIST_HEADER_SIZE: usize = 0x10;
const CLIP_LIST_ENTRY_SIZE: usize = 0x18;
const CLIP_LIST_MAX_COUNT: u32 = 6;
const CLIP_LIST_MAX_SIZE: usize = 0xA0;
const CAPTURE_IMAGE_SIZE: usize = 0x30;
const U32_INFO_SIZE: usize = 0x04;

const _: () = assert!(std::mem::size_of::<MagColorEffect>() == COLOR_EFFECT_SIZE);
const _: () = assert!(FILTER_LIST_MIN_GET_SIZE + (FILTER_LIST_MAX_COUNT as usize) * 8 == FILTER_LIST_MAX_SIZE);
const _: () = assert!(CLIP_LIST_HEADER_SIZE + (CLIP_LIST_MAX_COUNT as usize) * CLIP_LIST_ENTRY_SIZE == CLIP_LIST_MAX_SIZE);

/// Default identity transform `[1.0, 1.0, 0.0, 0.0]` (`win32kfull.sys` `0x1c033e320`).
const IDENTITY_TRANSFORM: [f64; 4] = [1.0, 1.0, 0.0, 0.0];

/// Default 5x5 identity color matrix (`win32kfull.sys` `0x1c0347660`).
fn identity_color_effect_bytes() -> [u8; COLOR_EFFECT_SIZE] {
    let eff = MagColorEffect::default();
    let mut out = [0u8; COLOR_EFFECT_SIZE];
    let mut idx = 0usize;
    for row in eff.transform {
        for cell in row {
            out[idx..idx + 4].copy_from_slice(&cell.to_le_bytes());
            idx += 4;
        }
    }
    out
}

fn encode_transform(t: &[f64; 4]) -> [u8; TRANSFORM_SIZE] {
    let mut out = [0u8; TRANSFORM_SIZE];
    for (i, &val) in t.iter().enumerate() {
        out[i * 8..(i + 1) * 8].copy_from_slice(&val.to_le_bytes());
    }
    out
}

fn decode_transform(raw: &[u8; TRANSFORM_SIZE]) -> [f64; 4] {
    [
        f64::from_le_bytes(raw[0..8].try_into().unwrap()),
        f64::from_le_bytes(raw[8..16].try_into().unwrap()),
        f64::from_le_bytes(raw[16..24].try_into().unwrap()),
        f64::from_le_bytes(raw[24..32].try_into().unwrap()),
    ]
}

fn encode_rect(r: RECT) -> [u8; SOURCE_RECT_SIZE] {
    let mut out = [0u8; SOURCE_RECT_SIZE];
    out[0..4].copy_from_slice(&r.left.to_le_bytes());
    out[4..8].copy_from_slice(&r.top.to_le_bytes());
    out[8..12].copy_from_slice(&r.right.to_le_bytes());
    out[12..16].copy_from_slice(&r.bottom.to_le_bytes());
    out
}

fn decode_rect(raw: &[u8]) -> RECT {
    RECT::new(
        i32::from_le_bytes(raw[0..4].try_into().unwrap()),
        i32::from_le_bytes(raw[4..8].try_into().unwrap()),
        i32::from_le_bytes(raw[8..12].try_into().unwrap()),
        i32::from_le_bytes(raw[12..16].try_into().unwrap()),
    )
}

#[inline]
fn is_rect_empty(r: RECT) -> bool {
    r.left >= r.right || r.top >= r.bottom
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MagTarget {
    Null,
    Fullscreen,
    Window(usize),
}

struct MagObject {
    source_rect: RECT,
    has_transform: bool,
    transform: [u8; TRANSFORM_SIZE],
    has_color_effect: bool,
    color_effect: [u8; COLOR_EFFECT_SIZE],
    filter_counts: [u32; 2],
    filter_hwnds: Vec<u64>,
    clip_fields: [u32; 3],
    clip_entries: Vec<[u8; CLIP_LIST_ENTRY_SIZE]>,
    use_image_filter: bool,
    bitmap_smoothing: u32,
}

impl Default for MagObject {
    fn default() -> Self {
        Self {
            source_rect: RECT::default(),
            has_transform: false,
            transform: encode_transform(&IDENTITY_TRANSFORM),
            has_color_effect: false,
            color_effect: identity_color_effect_bytes(),
            filter_counts: [0, 0],
            filter_hwnds: Vec::new(),
            clip_fields: [0, 0, 0],
            clip_entries: Vec::new(),
            use_image_filter: false,
            bitmap_smoothing: 0,
        }
    }
}

struct ThreadMagContext {
    refcount: u32,
    magnifiers: HashMap<MagTarget, MagObject>,
}

#[derive(Clone, Copy)]
struct DesktopInputTransform {
    owner_tid: u32,
    src: RECT,
    dst: RECT,
}

#[derive(Default)]
struct MagState {
    contexts: HashMap<u32, ThreadMagContext>,
    fullscreen_transform_owner: Option<u32>,
    fullscreen_color_owner: Option<u32>,
    input_transform: Option<DesktopInputTransform>,
    active_filter_count: u32,
}

static MAG_STATE: LazyLock<Mutex<MagState>> = LazyLock::new(|| Mutex::new(MagState::default()));

pub(crate) fn retire_magnification_thread(tid: u32) {
    MAG_STATE.lock().unwrap_or_else(|e| e.into_inner()).retire(tid);
}

pub(crate) fn retire_magnification_window(hwnd: usize) {
    let mut state = MAG_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let removed = state.contexts.values_mut()
        .filter_map(|ctx| ctx.magnifiers.remove(&MagTarget::Window(hwnd)))
        .filter(|mag| mag.use_image_filter)
        .count();
    state.active_filter_count = state.active_filter_count.saturating_sub(removed as u32);
}

#[inline]
fn current_thread_id() -> u32 {
    let tid = teb::current_tid();
    if tid != 0 {
        return tid;
    }
    let _ = teb::current();
    teb::current_tid()
}

#[inline]
unsafe fn set_ntstatus_error(status: NTSTATUS) {
    let dos = if status == STATUS_DEVICE_NOT_READY {
        teb::set_last_status(status as u32);
        ERROR_NOT_READY
    } else {
        ntdll::RtlNtStatusToDosError(status)
    };
    set_error(dos);
}

#[inline]
fn is_live_hwnd(h: usize) -> bool {
    h == window::DESKTOP_HWND || window::get(h).is_some_and(|w| !w.data().destroying)
}

#[inline]
fn validate_control_hwnd(hwnd: HWND) -> Result<(), NTSTATUS> {
    let h = hwnd as usize;
    if h == 0 || is_live_hwnd(h) {
        Ok(())
    } else {
        Err(STATUS_INVALID_PARAMETER)
    }
}

#[inline]
fn validate_context_target(hwnd: HWND) -> Result<MagTarget, NTSTATUS> {
    let h = hwnd as usize;
    if h == 0 {
        Ok(MagTarget::Null)
    } else if h == FULLSCREEN_MAGNIFIER_HWND {
        Ok(MagTarget::Fullscreen)
    } else if is_live_hwnd(h) {
        Ok(MagTarget::Window(h))
    } else {
        Err(STATUS_INVALID_PARAMETER)
    }
}

#[inline]
unsafe fn guest_dwm_composition_enabled() -> bool {
    let mut enabled: BOOL = FALSE;
    dwmapi::DwmIsCompositionEnabled(&mut enabled) == S_OK && enabled != FALSE
}

impl MagState {
    fn retire(&mut self, tid: u32) {
        if let Some(ctx) = self.contexts.remove(&tid) {
            let filters = ctx.magnifiers.values().filter(|mag| mag.use_image_filter).count();
            self.active_filter_count = self.active_filter_count.saturating_sub(filters as u32);
        }
        self.release_fullscreen_owners(tid);
        let _ = self.revoke_input_transform(tid);
    }

    fn revoke_input_transform(&mut self, tid: u32) -> Result<(), NTSTATUS> {
        let Some(existing) = self.input_transform else {
            return Err(STATUS_UNSUCCESSFUL);
        };
        if existing.owner_tid != tid {
            return Err(STATUS_UNSUCCESSFUL);
        }
        self.input_transform = None;
        Ok(())
    }

    fn apply_input_transform(&mut self, tid: u32, raw: &[u8; INPUT_TRANSFORM_SIZE]) -> Result<(), NTSTATUS> {
        let src = decode_rect(&raw[0..16]);
        let dst = decode_rect(&raw[16..32]);
        let op = u32::from_le_bytes(raw[32..36].try_into().unwrap());
        match op {
            0 => {
                if self.input_transform.is_some() || is_rect_empty(src) || is_rect_empty(dst) {
                    return Err(STATUS_UNSUCCESSFUL);
                }
                self.input_transform = Some(DesktopInputTransform { owner_tid: tid, src, dst });
                Ok(())
            }
            1 | 2 => {
                let Some(existing) = self.input_transform.as_mut() else {
                    return Err(STATUS_UNSUCCESSFUL);
                };
                if existing.owner_tid != tid || is_rect_empty(src) || is_rect_empty(dst) {
                    return Err(STATUS_UNSUCCESSFUL);
                }
                existing.src = src;
                if op == 1 {
                    existing.dst = dst;
                }
                Ok(())
            }
            3 => self.revoke_input_transform(tid),
            _ => Err(STATUS_UNSUCCESSFUL),
        }
    }

    fn release_fullscreen_owners(&mut self, tid: u32) {
        if self.fullscreen_transform_owner == Some(tid) {
            self.fullscreen_transform_owner = None;
        }
        if self.fullscreen_color_owner == Some(tid) {
            self.fullscreen_color_owner = None;
        }
    }

    fn lookup_fullscreen_or_thread_transform(&self, tid: u32) -> Option<&MagObject> {
        if let Some(owner) = self.fullscreen_transform_owner {
            if let Some(mag) = self.contexts.get(&owner).and_then(|c| c.magnifiers.get(&MagTarget::Fullscreen)) {
                return Some(mag);
            }
        }
        self.contexts.get(&tid).and_then(|c| c.magnifiers.get(&MagTarget::Fullscreen))
    }

    fn lookup_fullscreen_or_thread_color(&self, tid: u32) -> Option<&MagObject> {
        if let Some(owner) = self.fullscreen_color_owner {
            if let Some(mag) = self.contexts.get(&owner).and_then(|c| c.magnifiers.get(&MagTarget::Fullscreen)) {
                return Some(mag);
            }
        }
        self.contexts.get(&tid).and_then(|c| c.magnifiers.get(&MagTarget::Fullscreen))
    }
}

enum SetPayload {
    None,
    SourceRect(RECT),
    Transform([u8; TRANSFORM_SIZE]),
    InputTransform([u8; INPUT_TRANSFORM_SIZE]),
    ColorEffect([u8; COLOR_EFFECT_SIZE]),
    FilterList { counts: [u32; 2], hwnds: Vec<u64> },
    ClipList { fields: [u32; 3], entries: Vec<[u8; CLIP_LIST_ENTRY_SIZE]> },
    U32(u32),
}

unsafe fn marshal_set_payload(
    info_class: u32,
    data: *const u8,
    size: u32,
) -> Result<SetPayload, NTSTATUS> {
    let sz = size as usize;
    match info_class {
        MAG_INFO_CREATE | MAG_INFO_DESTROY => {
            if !data.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            Ok(SetPayload::None)
        }
        MAG_INFO_SOURCE_RECT => {
            if data.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if sz < SOURCE_RECT_SIZE {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let mut raw = [0u8; SOURCE_RECT_SIZE];
            memory::read_guest_io_bytes(data, &mut raw).map_err(|_| STATUS_INVALID_PARAMETER)?;
            Ok(SetPayload::SourceRect(decode_rect(&raw)))
        }
        MAG_INFO_TRANSFORM => {
            if data.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if sz < TRANSFORM_SIZE {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let mut raw = [0u8; TRANSFORM_SIZE];
            memory::read_guest_io_bytes(data, &mut raw).map_err(|_| STATUS_INVALID_PARAMETER)?;
            Ok(SetPayload::Transform(raw))
        }
        MAG_INFO_INPUT_TRANSFORM => {
            if data.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if sz < INPUT_TRANSFORM_SIZE {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let mut raw = [0u8; INPUT_TRANSFORM_SIZE];
            memory::read_guest_io_bytes(data, &mut raw).map_err(|_| STATUS_INVALID_PARAMETER)?;
            Ok(SetPayload::InputTransform(raw))
        }
        MAG_INFO_COLOR_EFFECT => {
            if data.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if sz < COLOR_EFFECT_SIZE {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let mut raw = [0u8; COLOR_EFFECT_SIZE];
            memory::read_guest_io_bytes(data, &mut raw).map_err(|_| STATUS_INVALID_PARAMETER)?;
            Ok(SetPayload::ColorEffect(raw))
        }
        MAG_INFO_FILTER_LIST => {
            if data.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if sz < FILTER_LIST_MIN_SET_SIZE {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let mut hdr = [0u8; FILTER_LIST_MIN_SET_SIZE];
            memory::read_guest_io_bytes(data, &mut hdr).map_err(|_| STATUS_INVALID_PARAMETER)?;
            let c1 = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
            let c2 = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
            if c1 > FILTER_LIST_MAX_COUNT || c2 > FILTER_LIST_MAX_COUNT {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let total = c1.checked_add(c2).ok_or(STATUS_INVALID_PARAMETER)?;
            if total > FILTER_LIST_MAX_COUNT {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let total_usize = total as usize;
            let mut raw_hwnds = vec![0u8; total_usize * 8];
            if !raw_hwnds.is_empty() {
                memory::read_guest_io_bytes(data.add(8), &mut raw_hwnds)
                    .map_err(|_| STATUS_INVALID_PARAMETER)?;
            }
            let mut hwnds = Vec::with_capacity(total_usize);
            for chunk in raw_hwnds.chunks_exact(8) {
                hwnds.push(u64::from_le_bytes(chunk.try_into().unwrap()));
            }
            Ok(SetPayload::FilterList { counts: [c1, c2], hwnds })
        }
        MAG_INFO_CLIP_LIST => {
            if data.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if sz < CLIP_LIST_HEADER_SIZE {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let mut hdr = [0u8; CLIP_LIST_HEADER_SIZE];
            memory::read_guest_io_bytes(data, &mut hdr).map_err(|_| STATUS_INVALID_PARAMETER)?;
            let count = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
            if count > CLIP_LIST_MAX_COUNT {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let fields = [
                u32::from_le_bytes(hdr[4..8].try_into().unwrap()),
                u32::from_le_bytes(hdr[8..12].try_into().unwrap()),
                u32::from_le_bytes(hdr[12..16].try_into().unwrap()),
            ];
            let count_usize = count as usize;
            let mut raw_entries = vec![0u8; count_usize * CLIP_LIST_ENTRY_SIZE];
            if !raw_entries.is_empty() {
                memory::read_guest_io_bytes(data.add(CLIP_LIST_HEADER_SIZE), &mut raw_entries)
                    .map_err(|_| STATUS_INVALID_PARAMETER)?;
            }
            let mut entries = Vec::with_capacity(count_usize);
            for chunk in raw_entries.chunks_exact(CLIP_LIST_ENTRY_SIZE) {
                entries.push(chunk.try_into().unwrap());
            }
            Ok(SetPayload::ClipList { fields, entries })
        }
        MAG_INFO_CAPTURE_IMAGE => Err(STATUS_INVALID_PARAMETER),
        MAG_INFO_USE_IMAGE_FILTER | MAG_INFO_BITMAP_SMOOTHING => {
            if data.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if sz < U32_INFO_SIZE {
                return Err(STATUS_INVALID_BUFFER_SIZE);
            }
            let mut raw = [0u8; U32_INFO_SIZE];
            memory::read_guest_io_bytes(data, &mut raw).map_err(|_| STATUS_INVALID_PARAMETER)?;
            Ok(SetPayload::U32(u32::from_le_bytes(raw)))
        }
        _ => Ok(SetPayload::None),
    }
}

/// Manages the calling thread's magnification context (`win32kfull.sys`
/// `0x1c02480c0..0x1c0248284`).
pub unsafe extern "win64" fn NtUserMagControl(action: u32, hwnd: HWND) -> BOOL {
    if let Err(status) = validate_control_hwnd(hwnd) {
        set_ntstatus_error(status);
        return FALSE;
    }

    let tid = current_thread_id();
    let mut state = MAG_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let status = match action {
        MAG_CONTROL_INITIALIZE => {
            if let Some(ctx) = state.contexts.get_mut(&tid) {
                let Some(count) = ctx.refcount.checked_add(1) else {
                    return fail_status(STATUS_UNSUCCESSFUL);
                };
                ctx.refcount = count;
            } else {
                state.contexts.insert(
                    tid,
                    ThreadMagContext {
                        refcount: 1,
                        magnifiers: HashMap::new(),
                    },
                );
            }
            STATUS_SUCCESS
        }
        MAG_CONTROL_UNINITIALIZE => {
            if let Some(ctx) = state.contexts.get_mut(&tid) {
                ctx.refcount = ctx.refcount.saturating_sub(1);
                if ctx.refcount == 0 {
                    state.retire(tid);
                }
                STATUS_SUCCESS
            } else {
                STATUS_OBJECT_NAME_NOT_FOUND
            }
        }
        MAG_CONTROL_COMPAT_2 | MAG_CONTROL_COMPAT_3 => STATUS_SUCCESS,
        _ => STATUS_INVALID_PARAMETER,
    };

    if status < 0 {
        set_ntstatus_error(status);
        return FALSE;
    }
    TRUE
}

/// Mutates per-magnifier or desktop magnification state (`win32kfull.sys`
/// `0x1c01dc8b0..0x1c01dd244`, core `0x1c01dddfc..0x1c01deb98`).
pub unsafe extern "win64" fn NtUserMagSetContextInformation(
    hwnd: HWND,
    info_class: u32,
    data: *const u8,
    size: u32,
) -> BOOL {
    let target = match validate_context_target(hwnd) {
        Ok(t) => t,
        Err(status) => {
            set_ntstatus_error(status);
            return FALSE;
        }
    };
    if (info_class as i32) >= MAG_INFO_CLASS_LIMIT {
        set_ntstatus_error(STATUS_INVALID_INFO_CLASS);
        return FALSE;
    }

    let payload = match marshal_set_payload(info_class, data, size) {
        Ok(p) => p,
        Err(status) => {
            set_ntstatus_error(status);
            return FALSE;
        }
    };

    let tid = current_thread_id();
    let dwm_enabled = guest_dwm_composition_enabled();
    let mut state = MAG_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if !state.contexts.contains_key(&tid) {
        set_ntstatus_error(STATUS_DEVICE_NOT_READY);
        return FALSE;
    }

    let result: Result<(), NTSTATUS> = match (info_class, payload) {
        (MAG_INFO_CREATE, SetPayload::None) => {
            if target == MagTarget::Null {
                Err(STATUS_INVALID_PARAMETER)
            } else {
                let ctx = state.contexts.get_mut(&tid).unwrap();
                if ctx.magnifiers.contains_key(&target) {
                    Err(STATUS_INVALID_PARAMETER)
                } else {
                    ctx.magnifiers.insert(target, MagObject::default());
                    Ok(())
                }
            }
        }
        (MAG_INFO_DESTROY, SetPayload::None) => {
            // Retail win32kfull (`0x1c01de5d8`) revokes caller-owned desktop
            // input transform unconditionally on class 1 before target lookup.
            let _ = state.revoke_input_transform(tid);
            if target == MagTarget::Null {
                Err(STATUS_INVALID_PARAMETER)
            } else {
                let removed = state.contexts.get_mut(&tid).unwrap().magnifiers.remove(&target);
                match removed {
                    None => Err(STATUS_INVALID_PARAMETER),
                    Some(mag) => {
                        if target == MagTarget::Fullscreen {
                            state.release_fullscreen_owners(tid);
                        } else if mag.use_image_filter {
                            state.active_filter_count = state.active_filter_count.saturating_sub(1);
                        }
                        Ok(())
                    }
                }
            }
        }
        (MAG_INFO_SOURCE_RECT, SetPayload::SourceRect(rect)) => match target {
            MagTarget::Window(_) => {
                let ctx = state.contexts.get_mut(&tid).unwrap();
                let Some(mag) = ctx.magnifiers.get_mut(&target) else {
                    return fail_status(STATUS_INVALID_PARAMETER);
                };
                mag.source_rect = rect;
                Ok(())
            }
            MagTarget::Null | MagTarget::Fullscreen => Err(STATUS_INVALID_PARAMETER),
        },
        (MAG_INFO_TRANSFORM, SetPayload::Transform(raw)) => match target {
            MagTarget::Null => Err(STATUS_INVALID_PARAMETER),
            MagTarget::Fullscreen => {
                let exists = state
                    .contexts
                    .get(&tid)
                    .is_some_and(|c| c.magnifiers.contains_key(&MagTarget::Fullscreen));
                if !exists {
                    Err(STATUS_INVALID_PARAMETER)
                } else {
                    let vals = decode_transform(&raw);
                    if vals[0] != vals[1] {
                        Err(STATUS_INVALID_PARAMETER)
                    } else if !dwm_enabled {
                        Err(STATUS_UNSUCCESSFUL)
                    } else {
                        let is_identity = raw == encode_transform(&IDENTITY_TRANSFORM);
                        match state.fullscreen_transform_owner {
                            Some(owner) if owner != tid => Err(STATUS_INVALID_PARAMETER),
                            Some(_) if is_identity => {
                                state.fullscreen_transform_owner = None;
                                let mag = state
                                    .contexts
                                    .get_mut(&tid)
                                    .unwrap()
                                    .magnifiers
                                    .get_mut(&MagTarget::Fullscreen)
                                    .unwrap();
                                mag.transform = raw;
                                mag.has_transform = true;
                                Ok(())
                            }
                            None if is_identity => {
                                let mag = state
                                    .contexts
                                    .get_mut(&tid)
                                    .unwrap()
                                    .magnifiers
                                    .get_mut(&MagTarget::Fullscreen)
                                    .unwrap();
                                mag.transform = raw;
                                mag.has_transform = true;
                                Ok(())
                            }
                            _ => {
                                state.fullscreen_transform_owner = Some(tid);
                                let mag = state
                                    .contexts
                                    .get_mut(&tid)
                                    .unwrap()
                                    .magnifiers
                                    .get_mut(&MagTarget::Fullscreen)
                                    .unwrap();
                                mag.transform = raw;
                                mag.has_transform = true;
                                Ok(())
                            }
                        }
                    }
                }
            }
            MagTarget::Window(_) => {
                let ctx = state.contexts.get_mut(&tid).unwrap();
                let Some(mag) = ctx.magnifiers.get_mut(&target) else {
                    return fail_status(STATUS_INVALID_PARAMETER);
                };
                mag.transform = raw;
                mag.has_transform = true;
                Ok(())
            }
        },
        (MAG_INFO_INPUT_TRANSFORM, SetPayload::InputTransform(raw)) => {
            state.apply_input_transform(tid, &raw)
        }
        (MAG_INFO_COLOR_EFFECT, SetPayload::ColorEffect(raw)) => match target {
            MagTarget::Null => Err(STATUS_INVALID_PARAMETER),
            MagTarget::Fullscreen => {
                let exists = state
                    .contexts
                    .get(&tid)
                    .is_some_and(|c| c.magnifiers.contains_key(&MagTarget::Fullscreen));
                if !exists {
                    Err(STATUS_INVALID_PARAMETER)
                } else if !dwm_enabled {
                    Err(STATUS_UNSUCCESSFUL)
                } else {
                    let is_identity = raw == identity_color_effect_bytes();
                    match state.fullscreen_color_owner {
                        Some(owner) if owner != tid => Err(STATUS_INVALID_PARAMETER),
                        Some(_) if is_identity => {
                            state.fullscreen_color_owner = None;
                            let mag = state
                                .contexts
                                .get_mut(&tid)
                                .unwrap()
                                .magnifiers
                                .get_mut(&MagTarget::Fullscreen)
                                .unwrap();
                            mag.color_effect = raw;
                            mag.has_color_effect = true;
                            Ok(())
                        }
                        None if is_identity => {
                            let mag = state
                                .contexts
                                .get_mut(&tid)
                                .unwrap()
                                .magnifiers
                                .get_mut(&MagTarget::Fullscreen)
                                .unwrap();
                            mag.color_effect = raw;
                            mag.has_color_effect = true;
                            Ok(())
                        }
                        _ => {
                            state.fullscreen_color_owner = Some(tid);
                            let mag = state
                                .contexts
                                .get_mut(&tid)
                                .unwrap()
                                .magnifiers
                                .get_mut(&MagTarget::Fullscreen)
                                .unwrap();
                            mag.color_effect = raw;
                            mag.has_color_effect = true;
                            Ok(())
                        }
                    }
                }
            }
            MagTarget::Window(_) => {
                if !dwm_enabled {
                    Err(STATUS_UNSUCCESSFUL)
                } else {
                    let ctx = state.contexts.get_mut(&tid).unwrap();
                    let Some(mag) = ctx.magnifiers.get_mut(&target) else {
                        return fail_status(STATUS_INVALID_PARAMETER);
                    };
                    mag.color_effect = raw;
                    mag.has_color_effect = true;
                    Ok(())
                }
            }
        },
        (MAG_INFO_FILTER_LIST, SetPayload::FilterList { counts, hwnds }) => match target {
            MagTarget::Window(_) => {
                if !dwm_enabled {
                    Err(STATUS_UNSUCCESSFUL)
                } else {
                    let ctx = state.contexts.get_mut(&tid).unwrap();
                    let Some(mag) = ctx.magnifiers.get_mut(&target) else {
                        return fail_status(STATUS_INVALID_PARAMETER);
                    };
                    mag.filter_counts = counts;
                    mag.filter_hwnds = hwnds;
                    Ok(())
                }
            }
            MagTarget::Null | MagTarget::Fullscreen => Err(STATUS_INVALID_PARAMETER),
        },
        (MAG_INFO_CLIP_LIST, SetPayload::ClipList { fields, entries }) => match target {
            MagTarget::Window(_) => {
                if !dwm_enabled {
                    Err(STATUS_UNSUCCESSFUL)
                } else {
                    let ctx = state.contexts.get_mut(&tid).unwrap();
                    let Some(mag) = ctx.magnifiers.get_mut(&target) else {
                        return fail_status(STATUS_INVALID_PARAMETER);
                    };
                    mag.clip_fields = fields;
                    mag.clip_entries = entries;
                    Ok(())
                }
            }
            MagTarget::Null | MagTarget::Fullscreen => Err(STATUS_INVALID_PARAMETER),
        },
        (MAG_INFO_USE_IMAGE_FILTER, SetPayload::U32(val)) => match target {
            MagTarget::Window(_) if (val & !1) == 0 => {
                let want = val != 0;
                let prev = {
                    let ctx = state.contexts.get_mut(&tid).unwrap();
                    let Some(mag) = ctx.magnifiers.get_mut(&target) else {
                        return fail_status(STATUS_INVALID_PARAMETER);
                    };
                    let old = mag.use_image_filter;
                    mag.use_image_filter = want;
                    old
                };
                if prev != want {
                    if want {
                        state.active_filter_count = state.active_filter_count.saturating_add(1);
                    } else {
                        state.active_filter_count = state.active_filter_count.saturating_sub(1);
                    }
                }
                Ok(())
            }
            _ => Err(STATUS_INVALID_PARAMETER),
        },
        (MAG_INFO_BITMAP_SMOOTHING, SetPayload::U32(val)) => match target {
            MagTarget::Null => Err(STATUS_INVALID_PARAMETER),
            MagTarget::Fullscreen | MagTarget::Window(_) => {
                if !dwm_enabled {
                    Err(STATUS_UNSUCCESSFUL)
                } else {
                    let ctx = state.contexts.get_mut(&tid).unwrap();
                    let Some(mag) = ctx.magnifiers.get_mut(&target) else {
                        return fail_status(STATUS_INVALID_PARAMETER);
                    };
                    mag.bitmap_smoothing = val;
                    Ok(())
                }
            }
        },
        _ => Err(STATUS_INVALID_PARAMETER),
    };

    match result {
        Ok(()) => TRUE,
        Err(status) => fail_status(status),
    }
}

/// Queries per-magnifier or desktop magnification state (`win32kfull.sys`
/// `0x1c01dd250..0x1c01dd6f2`, core `0x1c01dd6fc..0x1c01dddf4`).
pub unsafe extern "win64" fn NtUserMagGetContextInformation(
    hwnd: HWND,
    info_class: u32,
    data: *mut u8,
    size_ptr: *mut u32,
) -> BOOL {
    let target = match validate_context_target(hwnd) {
        Ok(t) => t,
        Err(status) => return fail_status(status),
    };
    if (info_class as i32) >= MAG_INFO_CLASS_LIMIT {
        return fail_status(STATUS_INVALID_INFO_CLASS);
    }

    if size_ptr.is_null() {
        return fail_status(STATUS_INVALID_PARAMETER);
    }
    let mut size_raw = [0u8; 4];
    if memory::read_guest_io_bytes(size_ptr.cast(), &mut size_raw).is_err() {
        return fail_status(STATUS_INVALID_PARAMETER);
    }
    let in_size = u32::from_le_bytes(size_raw) as usize;

    let mut capture_in = [0u8; CAPTURE_IMAGE_SIZE];
    let cap_size = match info_class {
        MAG_INFO_CREATE | MAG_INFO_DESTROY => return fail_status(STATUS_INVALID_PARAMETER),
        MAG_INFO_SOURCE_RECT => {
            if data.is_null() {
                return fail_status(STATUS_INVALID_PARAMETER);
            }
            if in_size < SOURCE_RECT_SIZE {
                return fail_status(STATUS_INVALID_BUFFER_SIZE);
            }
            SOURCE_RECT_SIZE
        }
        MAG_INFO_TRANSFORM => {
            if data.is_null() {
                return fail_status(STATUS_INVALID_PARAMETER);
            }
            if in_size < TRANSFORM_SIZE {
                return fail_status(STATUS_INVALID_BUFFER_SIZE);
            }
            TRANSFORM_SIZE
        }
        MAG_INFO_INPUT_TRANSFORM => {
            if data.is_null() {
                return fail_status(STATUS_INVALID_PARAMETER);
            }
            if in_size < INPUT_TRANSFORM_SIZE {
                return fail_status(STATUS_INVALID_BUFFER_SIZE);
            }
            INPUT_TRANSFORM_SIZE
        }
        MAG_INFO_COLOR_EFFECT => {
            if data.is_null() {
                return fail_status(STATUS_INVALID_PARAMETER);
            }
            if in_size < COLOR_EFFECT_SIZE {
                return fail_status(STATUS_INVALID_BUFFER_SIZE);
            }
            COLOR_EFFECT_SIZE
        }
        MAG_INFO_FILTER_LIST => {
            if data.is_null() {
                return fail_status(STATUS_INVALID_PARAMETER);
            }
            if in_size < FILTER_LIST_MIN_GET_SIZE {
                return fail_status(STATUS_INVALID_BUFFER_SIZE);
            }
            in_size.min(FILTER_LIST_MAX_SIZE)
        }
        MAG_INFO_CLIP_LIST => {
            if data.is_null() {
                return fail_status(STATUS_INVALID_PARAMETER);
            }
            if in_size < CLIP_LIST_HEADER_SIZE {
                return fail_status(STATUS_INVALID_BUFFER_SIZE);
            }
            in_size.min(CLIP_LIST_MAX_SIZE)
        }
        MAG_INFO_CAPTURE_IMAGE => {
            if data.is_null() {
                return fail_status(STATUS_INVALID_PARAMETER);
            }
            if in_size < CAPTURE_IMAGE_SIZE {
                return fail_status(STATUS_INVALID_BUFFER_SIZE);
            }
            if memory::read_guest_io_bytes(data.cast_const(), &mut capture_in).is_err() {
                return fail_status(STATUS_INVALID_PARAMETER);
            }
            CAPTURE_IMAGE_SIZE
        }
        MAG_INFO_USE_IMAGE_FILTER | MAG_INFO_BITMAP_SMOOTHING => {
            if data.is_null() {
                return fail_status(STATUS_INVALID_PARAMETER);
            }
            if in_size < U32_INFO_SIZE {
                return fail_status(STATUS_INVALID_BUFFER_SIZE);
            }
            U32_INFO_SIZE
        }
        _ => 0,
    };

    let tid = current_thread_id();
    let out_bytes: Result<Vec<u8>, NTSTATUS> = {
        let state = MAG_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = state.contexts.get(&tid) else {
            return fail_status(STATUS_DEVICE_NOT_READY);
        };

        match info_class {
            MAG_INFO_SOURCE_RECT => match target {
                MagTarget::Null => Err(STATUS_INVALID_PARAMETER),
                MagTarget::Fullscreen => state
                    .lookup_fullscreen_or_thread_transform(tid)
                    .map(|m| encode_rect(m.source_rect).to_vec())
                    .ok_or(STATUS_INVALID_PARAMETER),
                MagTarget::Window(_) => ctx
                    .magnifiers
                    .get(&target)
                    .map(|m| encode_rect(m.source_rect).to_vec())
                    .ok_or(STATUS_INVALID_PARAMETER),
            },
            MAG_INFO_TRANSFORM => match target {
                MagTarget::Null => Err(STATUS_INVALID_PARAMETER),
                MagTarget::Fullscreen => state
                    .lookup_fullscreen_or_thread_transform(tid)
                    .map(|m| {
                        if m.has_transform {
                            m.transform.to_vec()
                        } else {
                            encode_transform(&IDENTITY_TRANSFORM).to_vec()
                        }
                    })
                    .ok_or(STATUS_INVALID_PARAMETER),
                MagTarget::Window(_) => ctx
                    .magnifiers
                    .get(&target)
                    .map(|m| {
                        if m.has_transform {
                            m.transform.to_vec()
                        } else {
                            encode_transform(&IDENTITY_TRANSFORM).to_vec()
                        }
                    })
                    .ok_or(STATUS_INVALID_PARAMETER),
            },
            MAG_INFO_INPUT_TRANSFORM => match state.input_transform {
                None => Err(STATUS_UNSUCCESSFUL),
                Some(it) => {
                    let mut buf = [0u8; INPUT_TRANSFORM_SIZE];
                    buf[0..16].copy_from_slice(&encode_rect(it.src));
                    buf[16..32].copy_from_slice(&encode_rect(it.dst));
                    // Retail getter (`0x1c01dc88f`) always clears offset +0x20.
                    buf[32..36].copy_from_slice(&0u32.to_le_bytes());
                    Ok(buf.to_vec())
                }
            },
            MAG_INFO_COLOR_EFFECT => match target {
                MagTarget::Null => Err(STATUS_INVALID_PARAMETER),
                MagTarget::Fullscreen => state
                    .lookup_fullscreen_or_thread_color(tid)
                    .map(|m| {
                        if m.has_color_effect {
                            m.color_effect.to_vec()
                        } else {
                            identity_color_effect_bytes().to_vec()
                        }
                    })
                    .ok_or(STATUS_INVALID_PARAMETER),
                MagTarget::Window(_) => ctx
                    .magnifiers
                    .get(&target)
                    .map(|m| {
                        if m.has_color_effect {
                            m.color_effect.to_vec()
                        } else {
                            identity_color_effect_bytes().to_vec()
                        }
                    })
                    .ok_or(STATUS_INVALID_PARAMETER),
            },
            MAG_INFO_FILTER_LIST => match target {
                MagTarget::Window(_) => {
                    let Some(mag) = ctx.magnifiers.get(&target) else {
                        return fail_status(STATUS_INVALID_PARAMETER);
                    };
                    let needed = FILTER_LIST_MIN_GET_SIZE + mag.filter_hwnds.len() * 8;
                    if cap_size < needed {
                        Err(STATUS_INFO_LENGTH_MISMATCH)
                    } else {
                        let mut buf = Vec::with_capacity(needed);
                        buf.extend_from_slice(&mag.filter_counts[0].to_le_bytes());
                        buf.extend_from_slice(&mag.filter_counts[1].to_le_bytes());
                        for &h in &mag.filter_hwnds {
                            buf.extend_from_slice(&h.to_le_bytes());
                        }
                        Ok(buf)
                    }
                }
                MagTarget::Null | MagTarget::Fullscreen => Err(STATUS_INVALID_PARAMETER),
            },
            MAG_INFO_CLIP_LIST => match target {
                MagTarget::Window(_) => {
                    let Some(mag) = ctx.magnifiers.get(&target) else {
                        return fail_status(STATUS_INVALID_PARAMETER);
                    };
                    let needed =
                        CLIP_LIST_HEADER_SIZE + mag.clip_entries.len() * CLIP_LIST_ENTRY_SIZE;
                    if cap_size < needed {
                        Err(STATUS_INFO_LENGTH_MISMATCH)
                    } else {
                        let mut buf = Vec::with_capacity(needed);
                        buf.extend_from_slice(&(mag.clip_entries.len() as u32).to_le_bytes());
                        for &f in &mag.clip_fields {
                            buf.extend_from_slice(&f.to_le_bytes());
                        }
                        for entry in &mag.clip_entries {
                            buf.extend_from_slice(entry);
                        }
                        Ok(buf)
                    }
                }
                MagTarget::Null | MagTarget::Fullscreen => Err(STATUS_INVALID_PARAMETER),
            },
            MAG_INFO_CAPTURE_IMAGE => match target {
                MagTarget::Window(_) => {
                    let Some(mag) = ctx.magnifiers.get(&target) else {
                        return fail_status(STATUS_INVALID_PARAMETER);
                    };
                    if mag.clip_entries.is_empty() {
                        // Retail `0x1c01dd95e`: zero section handle & copy clip header.
                        let mut out = capture_in;
                        out[0x00..0x04].copy_from_slice(&0u32.to_le_bytes());
                        out[0x04..0x08].copy_from_slice(&0u32.to_le_bytes());
                        out[0x08..0x0c].copy_from_slice(&0u32.to_le_bytes());
                        out[0x0c..0x10].copy_from_slice(&mag.clip_fields[0].to_le_bytes());
                        out[0x10..0x14].copy_from_slice(&mag.clip_fields[1].to_le_bytes());
                        out[0x14..0x18].copy_from_slice(&mag.clip_fields[2].to_le_bytes());
                        out[0x28..0x30].copy_from_slice(&0u64.to_le_bytes());
                        Ok(out.to_vec())
                    } else {
                        // Retail `0x1c01dd954`: no external DWM capture process/port.
                        Err(STATUS_UNSUCCESSFUL)
                    }
                }
                MagTarget::Null | MagTarget::Fullscreen => Err(STATUS_INVALID_PARAMETER),
            },
            MAG_INFO_USE_IMAGE_FILTER => match target {
                MagTarget::Window(_) => ctx
                    .magnifiers
                    .get(&target)
                    .map(|m| u32::from(m.use_image_filter).to_le_bytes().to_vec())
                    .ok_or(STATUS_INVALID_PARAMETER),
                MagTarget::Null | MagTarget::Fullscreen => Err(STATUS_INVALID_PARAMETER),
            },
            MAG_INFO_BITMAP_SMOOTHING => match target {
                MagTarget::Null => Err(STATUS_INVALID_PARAMETER),
                MagTarget::Fullscreen | MagTarget::Window(_) => ctx
                    .magnifiers
                    .get(&target)
                    .map(|m| m.bitmap_smoothing.to_le_bytes().to_vec())
                    .ok_or(STATUS_INVALID_PARAMETER),
            },
            _ => Err(STATUS_INVALID_PARAMETER),
        }
    };

    let bytes = match out_bytes {
        Ok(b) => b,
        Err(status) => return fail_status(status),
    };

    if !memory::guest_io_accessible(data as usize, bytes.len(), true)
        || !memory::guest_io_accessible(size_ptr as usize, 4, true)
    {
        return fail_status(STATUS_INVALID_PARAMETER);
    }
    if memory::write_guest_io_bytes(data, &bytes).is_err()
        || memory::write_guest_io_bytes(size_ptr.cast(), &(bytes.len() as u32).to_le_bytes()).is_err()
    {
        return fail_status(STATUS_INVALID_PARAMETER);
    }
    TRUE
}

#[inline]
unsafe fn fail_status(status: NTSTATUS) -> BOOL {
    set_ntstatus_error(status);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{err, LPCWSTR};
    use crate::user32::{class, cursor, ws, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    const ERROR_INVALID_USER_BUFFER: u32 = 1784;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str) -> HWND {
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
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP,
            16,
            16,
            240,
            140,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    fn reset_state() {
        let mut st = MAG_STATE.lock().unwrap_or_else(|e| e.into_inner());
        *st = MagState::default();
    }

    #[test]
    fn mag_control_refcount_validation_and_error_contracts() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_state();
        unsafe {
            let hwnd = make_window("mag68_ctrl_wnd");
            assert!(!hwnd.is_null());

            // Uninitialize before initialize fails with ERROR_FILE_NOT_FOUND (STATUS_OBJECT_NAME_NOT_FOUND).
            set_error(0);
            assert_eq!(NtUserMagControl(MAG_CONTROL_UNINITIALIZE, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            // Invalid HWND (including fullscreen sentinel -3) fails with ERROR_INVALID_PARAMETER.
            set_error(0);
            assert_eq!(
                NtUserMagControl(MAG_CONTROL_INITIALIZE, 0x0009_9990usize as HWND),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            set_error(0);
            assert_eq!(
                NtUserMagControl(MAG_CONTROL_INITIALIZE, FULLSCREEN_MAGNIFIER_HWND as HWND),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid action >= 4 fails with ERROR_INVALID_PARAMETER.
            set_error(0);
            assert_eq!(NtUserMagControl(4, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Success preserves LastError.
            set_error(0x1357);
            assert_eq!(NtUserMagControl(MAG_CONTROL_COMPAT_2, null_mut()), TRUE);
            assert_eq!(NtUserMagControl(MAG_CONTROL_COMPAT_3, hwnd), TRUE);
            assert_eq!(NtUserMagControl(MAG_CONTROL_INITIALIZE, hwnd), TRUE);
            assert_eq!(NtUserMagControl(MAG_CONTROL_INITIALIZE, null_mut()), TRUE);
            assert_eq!(teb::last_error(), 0x1357);

            // Create a window magnifier; first uninit keeps context alive (refcount 2 -> 1).
            assert_eq!(
                NtUserMagSetContextInformation(hwnd, MAG_INFO_CREATE, null(), 0),
                TRUE
            );
            assert_eq!(NtUserMagControl(MAG_CONTROL_UNINITIALIZE, null_mut()), TRUE);
            let mut rect_buf = [0u8; SOURCE_RECT_SIZE];
            let mut sz = SOURCE_RECT_SIZE as u32;
            assert_eq!(
                NtUserMagGetContextInformation(hwnd, MAG_INFO_SOURCE_RECT, rect_buf.as_mut_ptr(), &mut sz),
                TRUE
            );

            // Second uninit drops refcount to 0 and tears down context + magnifiers.
            assert_eq!(NtUserMagControl(MAG_CONTROL_UNINITIALIZE, null_mut()), TRUE);
            set_error(0);
            assert_eq!(
                NtUserMagGetContextInformation(hwnd, MAG_INFO_SOURCE_RECT, rect_buf.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NOT_READY);

            // Third uninit fails with ERROR_FILE_NOT_FOUND.
            set_error(0);
            assert_eq!(NtUserMagControl(MAG_CONTROL_UNINITIALIZE, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
        reset_state();
    }

    #[test]
    fn mag_window_info_classes_roundtrip_and_errors() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_state();
        unsafe {
            let w1 = make_window("mag68_win_1");
            let w2 = make_window("mag68_win_2");
            assert!(!w1.is_null() && !w2.is_null());

            // Calling before NtUserMagControl(0) returns ERROR_NOT_READY.
            set_error(0);
            assert_eq!(NtUserMagSetContextInformation(w1, MAG_INFO_CREATE, null(), 0), FALSE);
            assert_eq!(teb::last_error(), ERROR_NOT_READY);

            assert_eq!(NtUserMagControl(MAG_CONTROL_INITIALIZE, null_mut()), TRUE);

            // Class 0 rejects non-NULL data and duplicate creation.
            let dummy = 0u32;
            set_error(0);
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_CREATE, (&dummy as *const u32).cast(), 4),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserMagSetContextInformation(w1, MAG_INFO_CREATE, null(), 0), TRUE);
            set_error(0);
            assert_eq!(NtUserMagSetContextInformation(w1, MAG_INFO_CREATE, null(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Defaults on newly created window magnifier: transform = identity, color = identity,
            // filter = 0/0, clip = 0, filter_flag = 0, smoothing = 0.
            let mut tr_out = [0xAAu8; TRANSFORM_SIZE + 2];
            let mut sz = TRANSFORM_SIZE as u32;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_TRANSFORM, tr_out.as_mut_ptr().add(1), &mut sz),
                TRUE
            );
            assert_eq!(sz, TRANSFORM_SIZE as u32);
            assert_eq!((tr_out[0], tr_out[TRANSFORM_SIZE + 1]), (0xAA, 0xAA));
            assert_eq!(&tr_out[1..1 + TRANSFORM_SIZE], &encode_transform(&IDENTITY_TRANSFORM));

            let mut col_out = [0x55u8; COLOR_EFFECT_SIZE];
            sz = COLOR_EFFECT_SIZE as u32;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_COLOR_EFFECT, col_out.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(sz, COLOR_EFFECT_SIZE as u32);
            assert_eq!(col_out, identity_color_effect_bytes());

            // Class 2: Source rectangle (unaligned I/O).
            let src = RECT::new(10, 20, 310, 220);
            let mut src_in = [0u8; SOURCE_RECT_SIZE + 2];
            src_in[1..1 + SOURCE_RECT_SIZE].copy_from_slice(&encode_rect(src));
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_SOURCE_RECT, src_in.as_ptr().add(1), SOURCE_RECT_SIZE as u32),
                TRUE
            );
            let mut src_out = [0u8; SOURCE_RECT_SIZE];
            sz = SOURCE_RECT_SIZE as u32;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_SOURCE_RECT, src_out.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(decode_rect(&src_out), src);

            // Class 3: Window transform allows anisotropic scale.
            let custom_tr = encode_transform(&[2.5, 1.75, -12.0, 34.5]);
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_TRANSFORM, custom_tr.as_ptr(), TRANSFORM_SIZE as u32),
                TRUE
            );
            sz = TRANSFORM_SIZE as u32;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_TRANSFORM, tr_out.as_mut_ptr().add(1), &mut sz),
                TRUE
            );
            assert_eq!(&tr_out[1..1 + TRANSFORM_SIZE], &custom_tr);

            // Class 5: Color effect.
            let mut custom_col = identity_color_effect_bytes();
            custom_col[0..4].copy_from_slice(&(-1.0f32).to_le_bytes());
            custom_col[80..84].copy_from_slice(&1.0f32.to_le_bytes());
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_COLOR_EFFECT, custom_col.as_ptr(), COLOR_EFFECT_SIZE as u32),
                TRUE
            );
            sz = COLOR_EFFECT_SIZE as u32;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_COLOR_EFFECT, col_out.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(col_out, custom_col);

            // Class 6: Window filter list (count1=1, count2=1, 2 HWNDs = 24 bytes).
            let mut flist = Vec::with_capacity(24);
            flist.extend_from_slice(&1u32.to_le_bytes());
            flist.extend_from_slice(&1u32.to_le_bytes());
            flist.extend_from_slice(&(w1 as u64).to_le_bytes());
            flist.extend_from_slice(&(w2 as u64).to_le_bytes());
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_FILTER_LIST, flist.as_ptr(), flist.len() as u32),
                TRUE
            );
            // Too-small output buffer (>= 8 but < 24) fails with ERROR_BAD_LENGTH (STATUS_INFO_LENGTH_MISMATCH).
            let mut flist_out = [0u8; 32];
            sz = 16;
            set_error(0);
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_FILTER_LIST, flist_out.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_BAD_LENGTH);
            // Exact/sufficient output buffer succeeds and reports 24 bytes.
            sz = 32;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_FILTER_LIST, flist_out.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(sz, 24);
            assert_eq!(&flist_out[..24], flist.as_slice());

            // Class 7 & Class 8: Clip list + capture image header interaction.
            let mut clip_zero = [0u8; CLIP_LIST_HEADER_SIZE];
            clip_zero[0..4].copy_from_slice(&0u32.to_le_bytes());
            clip_zero[4..8].copy_from_slice(&0x1111u32.to_le_bytes());
            clip_zero[8..12].copy_from_slice(&0x2222u32.to_le_bytes());
            clip_zero[12..16].copy_from_slice(&0x3333u32.to_le_bytes());
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_CLIP_LIST, clip_zero.as_ptr(), CLIP_LIST_HEADER_SIZE as u32),
                TRUE
            );
            let mut cap = [0xCCu8; CAPTURE_IMAGE_SIZE];
            sz = CAPTURE_IMAGE_SIZE as u32;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_CAPTURE_IMAGE, cap.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(sz, CAPTURE_IMAGE_SIZE as u32);
            assert_eq!(u32::from_le_bytes(cap[0x00..0x04].try_into().unwrap()), 0);
            assert_eq!(u32::from_le_bytes(cap[0x04..0x08].try_into().unwrap()), 0);
            assert_eq!(u32::from_le_bytes(cap[0x0c..0x10].try_into().unwrap()), 0x1111);
            assert_eq!(u32::from_le_bytes(cap[0x10..0x14].try_into().unwrap()), 0x2222);
            assert_eq!(u32::from_le_bytes(cap[0x14..0x18].try_into().unwrap()), 0x3333);
            assert_eq!(u64::from_le_bytes(cap[0x28..0x30].try_into().unwrap()), 0);

            // Setting 1 clip entry (16 + 24 = 40 bytes) roundtrips class 7 and causes class 8
            // to fail honestly with ERROR_GEN_FAILURE (no external DWM capture process).
            let mut clip_one = vec![0u8; CLIP_LIST_HEADER_SIZE + CLIP_LIST_ENTRY_SIZE];
            clip_one[0..4].copy_from_slice(&1u32.to_le_bytes());
            clip_one[4..8].copy_from_slice(&640u32.to_le_bytes());
            clip_one[8..12].copy_from_slice(&480u32.to_le_bytes());
            clip_one[12..16].copy_from_slice(&32u32.to_le_bytes());
            for (i, b) in clip_one[CLIP_LIST_HEADER_SIZE..].iter_mut().enumerate() {
                *b = (0x40 + i) as u8;
            }
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_CLIP_LIST, clip_one.as_ptr(), clip_one.len() as u32),
                TRUE
            );
            let mut clip_out = [0u8; CLIP_LIST_MAX_SIZE];
            sz = 20;
            set_error(0);
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_CLIP_LIST, clip_out.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_BAD_LENGTH);
            sz = CLIP_LIST_MAX_SIZE as u32;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_CLIP_LIST, clip_out.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(sz as usize, clip_one.len());
            assert_eq!(&clip_out[..clip_one.len()], clip_one.as_slice());

            sz = CAPTURE_IMAGE_SIZE as u32;
            set_error(0);
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_CAPTURE_IMAGE, cap.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_GEN_FAILURE);

            // Class 9: only 0 or 1 accepted.
            let bad_flag = 2u32.to_le_bytes();
            set_error(0);
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_USE_IMAGE_FILTER, bad_flag.as_ptr(), 4),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let one_flag = 1u32.to_le_bytes();
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_USE_IMAGE_FILTER, one_flag.as_ptr(), 4),
                TRUE
            );
            let mut u32_out = [0u8; 4];
            sz = 4;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_USE_IMAGE_FILTER, u32_out.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(u32::from_le_bytes(u32_out), 1);

            // Class 10: bitmap smoothing.
            let smooth = 7u32.to_le_bytes();
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_BITMAP_SMOOTHING, smooth.as_ptr(), 4),
                TRUE
            );
            sz = 4;
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_BITMAP_SMOOTHING, u32_out.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(u32::from_le_bytes(u32_out), 7);

            // Short buffer -> ERROR_INVALID_USER_BUFFER (1784); invalid class -> ERROR_INVALID_PARAMETER (87).
            set_error(0);
            assert_eq!(
                NtUserMagSetContextInformation(w1, MAG_INFO_SOURCE_RECT, src_in.as_ptr(), 8),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_USER_BUFFER);
            set_error(0);
            assert_eq!(
                NtUserMagSetContextInformation(w1, 11, null(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Read-only output buffer fails cleanly without crashing.
            let ro = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!ro.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(ro, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            sz = SOURCE_RECT_SIZE as u32;
            set_error(0);
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_SOURCE_RECT, ro.cast(), &mut sz),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(memory::VirtualFree(ro, 0, MEM_RELEASE), TRUE);

            // Destroy class 1 removes magnifier.
            assert_eq!(NtUserMagSetContextInformation(w1, MAG_INFO_DESTROY, null(), 0), TRUE);
            sz = 4;
            set_error(0);
            assert_eq!(
                NtUserMagGetContextInformation(w1, MAG_INFO_BITMAP_SMOOTHING, u32_out.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(NtUserMagControl(MAG_CONTROL_UNINITIALIZE, null_mut()), TRUE);
            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
        }
        reset_state();
    }

    #[test]
    fn mag_fullscreen_and_input_transform_cross_thread_ownership() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_state();
        unsafe {
            let fs = FULLSCREEN_MAGNIFIER_HWND as HWND;
            assert_eq!(NtUserMagControl(MAG_CONTROL_INITIALIZE, null_mut()), TRUE);
            assert_eq!(NtUserMagSetContextInformation(fs, MAG_INFO_CREATE, null(), 0), TRUE);

            // Fullscreen rejects anisotropic scale and NaN.
            let aniso = encode_transform(&[2.0, 3.0, 0.0, 0.0]);
            set_error(0);
            assert_eq!(
                NtUserMagSetContextInformation(fs, MAG_INFO_TRANSFORM, aniso.as_ptr(), TRANSFORM_SIZE as u32),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let nan_tr = encode_transform(&[f64::NAN, f64::NAN, 0.0, 0.0]);
            set_error(0);
            assert_eq!(
                NtUserMagSetContextInformation(fs, MAG_INFO_TRANSFORM, nan_tr.as_ptr(), TRANSFORM_SIZE as u32),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Window-only classes reject fullscreen HWND (-3).
            let src_raw = encode_rect(RECT::new(0, 0, 100, 100));
            set_error(0);
            assert_eq!(
                NtUserMagSetContextInformation(fs, MAG_INFO_SOURCE_RECT, src_raw.as_ptr(), SOURCE_RECT_SIZE as u32),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Set valid fullscreen transform + color effect + smoothing.
            let fs_tr = encode_transform(&[2.0, 2.0, 150.0, 75.0]);
            assert_eq!(
                NtUserMagSetContextInformation(fs, MAG_INFO_TRANSFORM, fs_tr.as_ptr(), TRANSFORM_SIZE as u32),
                TRUE
            );
            let mut fs_col = identity_color_effect_bytes();
            fs_col[0..4].copy_from_slice(&0.5f32.to_le_bytes());
            assert_eq!(
                NtUserMagSetContextInformation(fs, MAG_INFO_COLOR_EFFECT, fs_col.as_ptr(), COLOR_EFFECT_SIZE as u32),
                TRUE
            );
            let sm = 1u32.to_le_bytes();
            assert_eq!(
                NtUserMagSetContextInformation(fs, MAG_INFO_BITMAP_SMOOTHING, sm.as_ptr(), 4),
                TRUE
            );

            // Input transform (class 4): install (op=0), update src+dst (op=1), update src only (op=2).
            let make_it = |s: RECT, d: RECT, op: u32| -> [u8; INPUT_TRANSFORM_SIZE] {
                let mut b = [0u8; INPUT_TRANSFORM_SIZE];
                b[0..16].copy_from_slice(&encode_rect(s));
                b[16..32].copy_from_slice(&encode_rect(d));
                b[32..36].copy_from_slice(&op.to_le_bytes());
                b
            };
            let empty_it = make_it(RECT::new(10, 10, 10, 20), RECT::new(0, 0, 100, 100), 0);
            set_error(0);
            assert_eq!(
                NtUserMagSetContextInformation(null_mut(), MAG_INFO_INPUT_TRANSFORM, empty_it.as_ptr(), INPUT_TRANSFORM_SIZE as u32),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_GEN_FAILURE);

            let it0 = make_it(RECT::new(0, 0, 400, 300), RECT::new(0, 0, 800, 600), 0);
            assert_eq!(
                NtUserMagSetContextInformation(null_mut(), MAG_INFO_INPUT_TRANSFORM, it0.as_ptr(), INPUT_TRANSFORM_SIZE as u32),
                TRUE
            );
            let it2 = make_it(RECT::new(10, 20, 410, 320), RECT::new(5, 5, 10, 10), 2);
            assert_eq!(
                NtUserMagSetContextInformation(null_mut(), MAG_INFO_INPUT_TRANSFORM, it2.as_ptr(), INPUT_TRANSFORM_SIZE as u32),
                TRUE
            );
            let mut it_out = [0xFFu8; INPUT_TRANSFORM_SIZE];
            let mut sz = INPUT_TRANSFORM_SIZE as u32;
            assert_eq!(
                NtUserMagGetContextInformation(null_mut(), MAG_INFO_INPUT_TRANSFORM, it_out.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(decode_rect(&it_out[0..16]), RECT::new(10, 20, 410, 320));
            // op=2 preserves original dst!
            assert_eq!(decode_rect(&it_out[16..32]), RECT::new(0, 0, 800, 600));
            assert_eq!(u32::from_le_bytes(it_out[32..36].try_into().unwrap()), 0);

            // Second thread observes active fullscreen transform/color & input transform,
            // and is rejected when trying to hijack fullscreen or revoke input transform.
            let expected_tr = fs_tr;
            let expected_col = fs_col;
            let handle = std::thread::spawn(move || {
                let fs = FULLSCREEN_MAGNIFIER_HWND as HWND;
                assert_eq!(NtUserMagControl(MAG_CONTROL_INITIALIZE, null_mut()), TRUE);
                assert_eq!(NtUserMagSetContextInformation(fs, MAG_INFO_CREATE, null(), 0), TRUE);

                let mut got_tr = [0u8; TRANSFORM_SIZE];
                let mut sz = TRANSFORM_SIZE as u32;
                assert_eq!(
                    NtUserMagGetContextInformation(fs, MAG_INFO_TRANSFORM, got_tr.as_mut_ptr(), &mut sz),
                    TRUE
                );
                assert_eq!(got_tr, expected_tr);

                let mut got_col = [0u8; COLOR_EFFECT_SIZE];
                sz = COLOR_EFFECT_SIZE as u32;
                assert_eq!(
                    NtUserMagGetContextInformation(fs, MAG_INFO_COLOR_EFFECT, got_col.as_mut_ptr(), &mut sz),
                    TRUE
                );
                assert_eq!(got_col, expected_col);

                // Hijacking fullscreen transform/color fails with ERROR_INVALID_PARAMETER.
                let rival_tr = encode_transform(&[3.0, 3.0, 0.0, 0.0]);
                set_error(0);
                assert_eq!(
                    NtUserMagSetContextInformation(fs, MAG_INFO_TRANSFORM, rival_tr.as_ptr(), TRANSFORM_SIZE as u32),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                // Foreign thread cannot revoke input transform (op=3).
                let mut revoke = [0u8; INPUT_TRANSFORM_SIZE];
                revoke[32..36].copy_from_slice(&3u32.to_le_bytes());
                set_error(0);
                assert_eq!(
                    NtUserMagSetContextInformation(null_mut(), MAG_INFO_INPUT_TRANSFORM, revoke.as_ptr(), INPUT_TRANSFORM_SIZE as u32),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_GEN_FAILURE);

                assert_eq!(NtUserMagControl(MAG_CONTROL_UNINITIALIZE, null_mut()), TRUE);
            });
            handle.join().unwrap();

            // Destroying fullscreen magnifier (class 1) revokes input transform and clears desktop owners.
            assert_eq!(NtUserMagSetContextInformation(fs, MAG_INFO_DESTROY, null(), 0), TRUE);
            sz = INPUT_TRANSFORM_SIZE as u32;
            set_error(0);
            assert_eq!(
                NtUserMagGetContextInformation(null_mut(), MAG_INFO_INPUT_TRANSFORM, it_out.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_GEN_FAILURE);

            assert_eq!(NtUserMagControl(MAG_CONTROL_UNINITIALIZE, null_mut()), TRUE);
        }
        reset_state();
    }
}
