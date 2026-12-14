//! Ordinal contracts checked against x64 SHCore 10.0.26100.863. The rectangle
//! APIs use two different layouts: float XYWH and signed LONG edge coordinates.
use super::{scale_for_dpi, GetScaleFactorForDevice};
use crate::kernel32::process::MulDiv;
use crate::misc::uxtheme;
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, HWND, S_OK};
use crate::user32::{guest, monitor, window};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};

// #282-284: one non-recursive suspension, visible only to its owning thread.
static SUSPENDED: AtomicU32 = AtomicU32::new(0);

pub(super) extern "win64" fn SuspendSHNotify() -> bool {
    SUSPENDED
        .compare_exchange(
            0,
            crate::teb::thread_id(),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

pub(super) extern "win64" fn ResumeSHNotify() -> bool {
    SUSPENDED
        .compare_exchange(
            crate::teb::thread_id(),
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

pub(in crate::misc) extern "win64" fn IsNotifySuspended() -> bool {
    let owner = SUSPENDED.load(Ordering::Acquire);
    owner != 0 && owner == crate::teb::current_tid()
}

// SHCore keeps a separate (callback, ID) namespace from COMCTL32. Share
// dispatch frames, cleanup on WM_NCDESTROY and reentrant removal handling.
fn owned(hwnd: HWND) -> bool {
    window::get(hwnd as usize).is_some_and(|w| w.tid == crate::teb::thread_id())
}

pub(super) unsafe extern "win64" fn SHSetWindowSubclass(
    hwnd: HWND,
    proc: usize,
    id: usize,
    data: usize,
) -> bool {
    owned(hwnd) && uxtheme::set_subclass(hwnd, proc, id, data, true) != 0
}

pub(super) unsafe extern "win64" fn SHGetWindowSubclassData(
    hwnd: HWND,
    proc: usize,
    id: usize,
    data: *mut usize,
) -> bool {
    if !data.is_null() && !guest::valid(data as usize, 8, true) {
        return false;
    }
    if !owned(hwnd) {
        if !data.is_null() {
            data.write_unaligned(0);
        }
        return false;
    }
    uxtheme::get_subclass(hwnd, proc, id, data, true) != 0
}

pub(super) unsafe extern "win64" fn SHRemoveWindowSubclass(
    hwnd: HWND,
    proc: usize,
    id: usize,
) -> bool {
    owned(hwnd) && uxtheme::remove_subclass(hwnd, proc, id, true) != 0
}

unsafe fn prop(hwnd: HWND, name: &str) -> u32 {
    if hwnd.is_null() {
        return 0;
    }
    window::GetPropW(hwnd, crate::strings::to_wide_z(name).as_ptr()) as u32
}

unsafe fn override_scale(hwnd: HWND) -> u32 {
    match prop(hwnd, "WindowOverrideScaleFactor") {
        0 => 100,
        value => value,
    }
}

unsafe fn legacy_scale(hwnd: HWND, percent: u32) -> u32 {
    if prop(hwnd, "WindowLegacyScaleFactor") as u8 == 0 {
        return percent;
    }
    match percent {
        0..=128 => 100,
        129..=177 => 140,
        _ => 180,
    }
}

unsafe fn publish(hwnd: HWND, out: *mut u32, value: impl FnOnce() -> u32) -> HRESULT {
    if !guest::valid(out as usize, 4, true) {
        return E_POINTER;
    }
    if !hwnd.is_null() && !window::exists(hwnd as usize) {
        out.write_unaligned(100);
        return E_INVALIDARG;
    }
    out.write_unaligned(value());
    S_OK
}

pub(super) unsafe extern "win64" fn GetPhysicalDpiForDevice(_device: i32) -> u32 {
    monitor::primary_dpi()
}

pub(super) unsafe extern "win64" fn GetOverrideScaleFactorForWindow(
    hwnd: HWND,
    out: *mut u32,
) -> HRESULT {
    publish(hwnd, out, || override_scale(hwnd))
}

pub(super) unsafe extern "win64" fn GetSystemScaleFactorForWindow(
    hwnd: HWND,
    out: *mut u32,
) -> HRESULT {
    publish(hwnd, out, || {
        legacy_scale(
            hwnd,
            scale_for_dpi(monitor::dpi_for_window(hwnd as usize)) as u32,
        )
    })
}

pub(super) unsafe extern "win64" fn GetProposedScaleFactorForWindow(
    hwnd: HWND,
    percent: u32,
    out: *mut u32,
) -> HRESULT {
    publish(hwnd, out, || {
        legacy_scale(hwnd, percent).wrapping_mul(override_scale(hwnd)) / 100
    })
}

pub(super) unsafe extern "win64" fn GetScaleFactorForWindow(hwnd: HWND, out: *mut u32) -> HRESULT {
    publish(hwnd, out, || {
        let mut ancestor = hwnd;
        for _ in 0..256 {
            if ancestor.is_null() {
                break;
            }
            if prop(ancestor, "ViewPresentationModeForScaling") != 0 {
                return 150;
            }
            ancestor = window::GetAncestor(ancestor, 1);
        }
        let system = scale_for_dpi(monitor::dpi_for_window(hwnd as usize)) as u32;
        legacy_scale(hwnd, system).wrapping_mul(override_scale(hwnd)) / 100
    })
}

// CVTTSS2SI returns the integer indefinite value for nonrepresentable inputs.
fn pixels(percent: u32, relative: f32) -> i32 {
    let v = percent as f32 * relative / 100.0;
    if (-2147483648.0..2147483648.0).contains(&v) {
        v as i32
    } else {
        i32::MIN
    }
}

pub(super) unsafe extern "win64" fn ScaleRelativePixelsForDevice(device: i32, value: f32) -> i32 {
    pixels(GetScaleFactorForDevice(device) as u32, value)
}

type Edges = [i32; 4];
type Relative = [f32; 4];

pub(super) unsafe extern "win64" fn RelativeRectFromPhysicalRectWithScale(
    percent: u32,
    src: *const Edges,
    dst: *mut Relative,
) {
    if guest::valid(src as usize, 16, false) && guest::valid(dst as usize, 16, true) {
        let [l, t, r, b] = src.read_unaligned();
        let scale = percent as f32 / 100.0;
        dst.write_unaligned([l, t, r.wrapping_sub(l), b.wrapping_sub(t)].map(|v| v as f32 / scale));
    }
}

// Despite the historical name, #223 consumes RECT and produces float XYWH.
pub(super) unsafe extern "win64" fn PhysicalRectFromScaledRect(
    device: i32,
    src: *const Edges,
    dst: *mut Relative,
) {
    RelativeRectFromPhysicalRectWithScale(GetScaleFactorForDevice(device) as u32, src, dst)
}

unsafe fn map(percent: u32, hwnd: HWND, src: *const Relative, dst: *mut Edges) -> HRESULT {
    if !guest::valid(src as usize, 16, false) || !guest::valid(dst as usize, 16, true) {
        return E_POINTER;
    }
    let [x, y, w, h] = src.read_unaligned().map(|v| pixels(percent, v));
    let mut rect = [x, y, x.wrapping_add(w), y.wrapping_add(h)];
    if !hwnd.is_null()
        && window::map_points_dpi(hwnd, null_mut(), rect.as_mut_ptr().cast(), 2, None).is_none()
    {
        return E_INVALIDARG;
    }
    dst.write_unaligned(rect);
    S_OK
}

pub(super) unsafe extern "win64" fn ScaleAndMapRelativeRectForDevice(
    device: i32,
    hwnd: HWND,
    src: *const Relative,
    dst: *mut Edges,
) {
    map(GetScaleFactorForDevice(device) as u32, hwnd, src, dst);
}

pub(super) unsafe extern "win64" fn ScaleAndMapRelativeRect(
    hwnd: HWND,
    src: *const Relative,
    dst: *mut Edges,
) -> HRESULT {
    let mut percent = 0;
    let hr = GetScaleFactorForWindow(hwnd, &mut percent);
    if hr < 0 {
        return hr;
    }
    map(percent, hwnd, src, dst)
}

unsafe fn scale_edges(origin: i32, extent: i32, src: *const Edges, dst: *mut Edges, inverse: bool) {
    if !guest::valid(src as usize, 16, false) || !guest::valid(dst as usize, 16, true) {
        return;
    }
    let scale = |v, factor| {
        if inverse {
            MulDiv(v, 100, factor)
        } else {
            MulDiv(v, factor, 100)
        }
    };
    let [l, t, r, b] = src.read_unaligned();
    let x = scale(l, origin);
    let y = scale(t, origin);
    dst.write_unaligned([
        x,
        y,
        x.wrapping_add(scale(r.wrapping_sub(l), extent)),
        y.wrapping_add(scale(b.wrapping_sub(t), extent)),
    ]);
}

pub(super) unsafe extern "win64" fn PhysicalRectFromRelativeRectWithScales(
    origin: i32,
    extent: i32,
    src: *const Edges,
    dst: *mut Edges,
) {
    scale_edges(origin, extent, src, dst, false)
}

pub(super) unsafe extern "win64" fn RelativeRectFromPhysicalRectWithScales(
    origin: i32,
    extent: i32,
    src: *const Edges,
    dst: *mut Edges,
) {
    scale_edges(origin, extent, src, dst, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_edges_stage_overlapping_unaligned_input_and_round_extents_separately() {
        unsafe {
            let mut buf = [0x77u8; 18];
            let p = buf.as_mut_ptr().add(1).cast::<Edges>();
            p.write_unaligned([-3, 5, 8, 14]);
            PhysicalRectFromRelativeRectWithScales(150, 200, p, p);
            assert_eq!(p.read_unaligned(), [-5, 8, 17, 26]);
            RelativeRectFromPhysicalRectWithScales(150, 200, p, p);
            assert_eq!(p.read_unaligned(), [-3, 5, 8, 14]);
            RelativeRectFromPhysicalRectWithScale(200, p, p.cast());
            assert_eq!(p.cast::<Relative>().read_unaligned(), [-1.5, 2.5, 5.5, 4.5]);
            assert_eq!((buf[0], buf[17]), (0x77, 0x77));
            assert_eq!(pixels(125, -1.5), -1);
            assert_eq!(pixels(200, f32::NAN), i32::MIN);
        }
    }

    #[test]
    fn suspension_is_exclusive_but_only_observed_on_owning_thread() {
        assert!(SuspendSHNotify());
        assert!(!SuspendSHNotify());
        let other =
            std::thread::spawn(|| (IsNotifySuspended(), SuspendSHNotify(), ResumeSHNotify()))
                .join()
                .unwrap();
        assert!(IsNotifySuspended());
        assert!(ResumeSHNotify());
        assert_eq!(other, (false, false, false));
        assert!(!ResumeSHNotify());
    }
}
