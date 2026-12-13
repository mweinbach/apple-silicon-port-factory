//! Window device-context acquisition and HRGN lifetime. Adapted from
//! Wine 12.0-rc2 dlls/win32u/dce.c. Copyright 1993, 1994, 1995, 2001, 2004,
//! 2005, 2008 Alexandre Julliard and 1996, 1997, 1999 Alex Korobka.
//! LGPL-2.1-or-later.

use super::*;
use crate::misc::gdi32::{self as gdi, RegionData};

pub(super) const DCX_WINDOW: u32 = 0x0001;
const DCX_CACHE: u32 = 0x0002;
const DCX_NORESETATTRS: u32 = 0x0004;
const DCX_CLIPCHILDREN: u32 = 0x0008;
const DCX_CLIPSIBLINGS: u32 = 0x0010;
const DCX_PARENTCLIP: u32 = 0x0020;
const DCX_EXCLUDERGN: u32 = 0x0040;
const DCX_INTERSECTRGN: u32 = 0x0080;
const DCX_LOCKWINDOWUPDATE: u32 = 0x0400;
pub(super) const DCX_USESTYLE: u32 = 0x0001_0000;
const EXTRA_CLIP: u32 = DCX_INTERSECTRGN | DCX_EXCLUDERGN;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
const CS_OWNDC: u32 = 0x0020;
const CS_CLASSDC: u32 = 0x0040;
const INVALID_HANDLE: u32 = 6;
const NOT_ENOUGH_MEMORY: u32 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Request {
    hwnd: usize,
    flags: u32,
    extra: usize,
}

struct Lease {
    request: Request,
    // Repeated ordinary GetDC requests share a window's GDI backing.
    // Only a change of clipping policy requires an extra stack entry.
    count: usize,
    clip: Option<RegionData>,
}

#[derive(Default)]
struct Binding {
    persistent: Option<Lease>,
    cached: Vec<Lease>,
}

impl Binding {
    fn active(&self) -> Option<&Lease> {
        self.cached.last().or(self.persistent.as_ref())
    }

    fn owns(&self, handle: usize) -> bool {
        self.cached
            .iter()
            .chain(self.persistent.iter())
            .any(|lease| lease.request.extra == handle)
    }
}

fn bindings() -> &'static Mutex<HashMap<usize, Binding>> {
    static BINDINGS: OnceLock<Mutex<HashMap<usize, Binding>>> = OnceLock::new();
    BINDINGS.get_or_init(|| Mutex::new(HashMap::new()))
}

impl Request {
    fn clip(self) -> Result<Option<RegionData>, u32> {
        let extra = if self.flags & EXTRA_CLIP == 0 {
            None
        } else if self.extra == 0 {
            Some(RegionData::empty())
        } else {
            Some(gdi::snapshot_region(self.extra).ok_or(INVALID_HANDLE)?)
        };
        let (mut area, origin) = if self.hwnd == DESKTOP_HWND {
            if extra.is_none() {
                return Ok(None);
            }
            let r = misc::virtual_screen();
            (
                RegionData::from_rect(r.left, r.top, r.right, r.bottom),
                POINT::default(),
            )
        } else {
            let w = get(self.hwnd).ok_or(e::INVALID_WINDOW_HANDLE)?;
            let (style, shaped, minimized) = {
                let d = w.data();
                (d.style, d.shape.is_some(), d.minimized)
            };
            let (children, siblings) = if self.flags & DCX_USESTYLE != 0 {
                (style & WS_CLIPCHILDREN != 0, style & WS_CLIPSIBLINGS != 0)
            } else {
                (
                    self.flags & DCX_CLIPCHILDREN != 0,
                    self.flags & DCX_CLIPSIBLINGS != 0,
                )
            };
            let children = children && self.flags & DCX_WINDOW == 0;
            if extra.is_none() && !shaped && !children && !minimized && style & ws::CHILD == 0 {
                return Ok(None);
            }
            let outer = self.flags & DCX_WINDOW != 0;
            let area =
                drawing::dc_region(&w, outer, children, siblings).ok_or(NOT_ENOUGH_MEMORY)?;
            let origin = if outer {
                window_rect_screen(self.hwnd).map(|r| POINT {
                    x: r.left,
                    y: r.top,
                })
            } else {
                client_origin_screen(self.hwnd)
            }
            .ok_or(e::INVALID_WINDOW_HANDLE)?;
            (area, origin)
        };
        if let Some(mut extra) = extra {
            // Unlike InvalidateRgn, GetDCEx takes its HRGN in screen coordinates.
            paint::translate(
                &mut extra,
                origin.x.checked_neg().ok_or(e::INVALID_PARAMETER)?,
                origin.y.checked_neg().ok_or(e::INVALID_PARAMETER)?,
            )
            .ok_or(e::INVALID_PARAMETER)?;
            area = if self.flags & DCX_INTERSECTRGN != 0 {
                RegionData::intersect(&area, &extra)
            } else {
                RegionData::subtract(&area, &extra)
            }
            .ok_or(NOT_ENOUGH_MEMORY)?;
        }
        Ok(Some(area))
    }
}

// Wine win32u/dce.c applies the window's default layout to both client
// and outer DCs. Acquisition and paint clips remain in device coordinates.
pub(super) fn set_window_layout(w: &Window, hdc: usize) -> bool {
    let rtl = w.data().exstyle & EX_LAYOUTRTL != 0;
    !rtl || unsafe { gdi::SetLayout(hdc, 1) != u32::MAX }
}

fn acquire_dc(hwnd: HWND, extra: usize, flags: u32) -> Result<usize, u32> {
    let owner = if hwnd.is_null() {
        DESKTOP_HWND
    } else {
        hwnd as usize
    };
    let persistent = if owner == DESKTOP_HWND {
        false
    } else {
        let w = get(owner).ok_or(e::INVALID_WINDOW_HANDLE)?;
        flags & (DCX_WINDOW | DCX_PARENTCLIP | DCX_CACHE | DCX_LOCKWINDOWUPDATE) == 0
            && w.class.style.load(Ordering::Relaxed) & (CS_OWNDC | CS_CLASSDC) != 0
    };
    let hdc = drawing::get_dc(hwnd, flags & DCX_WINDOW != 0);
    if hdc == 0 {
        return Err(crate::teb::last_error());
    }
    let request = Request {
        hwnd: owner,
        flags,
        extra: if flags & EXTRA_CLIP != 0 { extra } else { 0 },
    };
    // Query the window hierarchy without holding the acquisition lock.
    let clip = request.clip()?;
    if get(owner).is_some_and(|w| !set_window_layout(&w, hdc)) {
        return Err(INVALID_HANDLE);
    }
    let mut map = bindings().lock().unwrap();
    if gdi::dc_window_handle(hdc) != owner || (owner != DESKTOP_HWND && !exists(owner)) {
        return Err(e::INVALID_WINDOW_HANDLE);
    }
    let binding = map.entry(hdc).or_default();
    if persistent && flags & EXTRA_CLIP == 0 && binding.persistent.is_some() {
        // CS_OWNDC and CS_CLASSDC keep their extra clip on an ordinary GetDC.
        return Ok(hdc);
    }
    if !persistent {
        if let Some(top) = binding
            .cached
            .last_mut()
            .filter(|top| top.request == request)
        {
            top.count = top.count.checked_add(1).ok_or(NOT_ENOUGH_MEMORY)?;
            return Ok(hdc);
        }
        binding
            .cached
            .try_reserve(1)
            .map_err(|_| NOT_ENOUGH_MEMORY)?;
    }
    if !persistent || binding.cached.is_empty() {
        if !gdi::set_acquisition_clip(hdc, clip.clone()) {
            return Err(NOT_ENOUGH_MEMORY);
        }
        if !gdi::bypass_drawing_lock(hdc, flags & DCX_LOCKWINDOWUPDATE != 0) {
            gdi::set_acquisition_clip(hdc, binding.active().and_then(|l| l.clip.clone()));
            return Err(INVALID_HANDLE);
        }
    }
    let lease = Lease {
        request,
        clip,
        count: 1,
    };
    if persistent {
        if let Some(old) = binding.persistent.replace(lease) {
            let old = old.request.extra;
            if old != 0 && !binding.owns(old) {
                gdi::take_region(old);
            }
        }
    } else {
        binding.cached.push(lease);
    }
    Ok(hdc)
}

pub(super) fn acquire(hwnd: HWND, extra: usize, flags: u32) -> usize {
    match acquire_dc(hwnd, extra, flags) {
        Ok(hdc) => hdc,
        Err(err) => {
            set_error(err);
            0
        }
    }
}

// ReleaseDC identifies the acquisition by HDC. Windows accepts a null or
// mismatched HWND here. A cached context is released exactly once, while
// private and class contexts remain associated with their windows.
pub(super) fn release(hdc: usize) -> i32 {
    let painting = get(gdi::dc_window_handle(hdc)).is_some_and(|w| w.data().paint.painting());
    let mut map = bindings().lock().unwrap();
    let Some(binding) = map.get_mut(&hdc) else {
        return 0;
    };
    let Some(top) = binding.cached.last_mut() else {
        return binding.persistent.is_some() as i32;
    };
    if top.count > 1 {
        top.count -= 1;
        return 1;
    }
    let Some(lease) = binding.cached.pop() else {
        return 0;
    };
    let restore = binding.active().and_then(|prev| prev.clip.clone());
    let bypass = binding
        .active()
        .is_some_and(|l| l.request.flags & DCX_LOCKWINDOWUPDATE != 0);
    if !gdi::set_acquisition_clip(hdc, restore) || !gdi::bypass_drawing_lock(hdc, bypass) {
        gdi::set_acquisition_clip(hdc, lease.clip.clone());
        binding.cached.push(lease);
        return 0;
    }
    let extra = lease.request.extra;
    if extra != 0 && !binding.owns(extra) {
        gdi::take_region(extra);
    }
    if binding.active().is_none() {
        map.remove(&hdc);
        if !painting && lease.request.flags & DCX_NORESETATTRS == 0 {
            return gdi::reset_dc_attributes(hdc) as i32;
        }
    }
    1
}

pub(super) fn forget(hwnd: usize) {
    let mut map = bindings().lock().unwrap();
    map.retain(|_, binding| {
        if binding.active().is_some_and(|l| l.request.hwnd != hwnd) {
            return true;
        }
        for lease in binding.cached.iter().chain(binding.persistent.iter()) {
            if lease.request.extra != 0 {
                gdi::take_region(lease.request.extra);
            }
        }
        false
    });
}

// Shape and placement changes affect currently held DCs, including those
// belonging to parents, children and clipped siblings. Recompute without
// holding the table lock, then recheck that the acquisition is still live.
pub(super) fn refresh(changed: &Window) {
    let requests: Vec<_> = bindings()
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(&hdc, b)| {
            b.cached
                .iter()
                .chain(b.persistent.iter())
                .map(move |l| (hdc, l.request))
        })
        .filter(|(_, r)| r.hwnd != DESKTOP_HWND)
        .collect();
    if requests.is_empty() {
        return;
    }
    let root = {
        let d = changed.data();
        if d.style & ws::CHILD != 0 {
            d.parent
        } else {
            changed.hwnd
        }
    };
    for (hdc, request) in requests {
        if request.hwnd != root && !is_child_of(request.hwnd, root) {
            continue;
        }
        if request.hwnd == changed.hwnd {
            // Keep a held DC's bitmap extent and outer/client offsets in
            // sync even when the application does not reacquire the handle.
            if request.flags & DCX_WINDOW != 0 {
                drawing::outer_dc(changed);
            } else {
                drawing::dc(changed, false);
            }
        }
        let Ok(clip) = request.clip() else { continue };
        let mut map = bindings().lock().unwrap();
        let Some(binding) = map.get_mut(&hdc) else {
            continue;
        };
        if binding.active().is_some_and(|l| l.request == request)
            && !gdi::set_acquisition_clip(hdc, clip.clone())
        {
            continue;
        }
        for lease in binding
            .cached
            .iter_mut()
            .chain(binding.persistent.iter_mut())
        {
            if lease.request == request {
                lease.clip = clip.clone();
            }
        }
    }
}

pub(in crate::user32) fn window_from_dc(hdc: usize) -> HWND {
    let hwnd = gdi::dc_window_handle(hdc);
    let active = bindings()
        .lock()
        .unwrap()
        .get(&hdc)
        .and_then(Binding::active)
        .is_some_and(|lease| lease.request.hwnd == hwnd);
    if hwnd == DESKTOP_HWND {
        return if active {
            hwnd as HWND
        } else {
            std::ptr::null_mut()
        };
    }
    let Some(w) = get(hwnd) else {
        return std::ptr::null_mut();
    };
    if active || (!gdi::is_outer_dc(hdc) && w.data().paint.painting()) {
        hwnd as HWND
    } else {
        std::ptr::null_mut()
    }
}
