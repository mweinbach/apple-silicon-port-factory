//! Private DWM shared visuals for the Win10 (build 19045) guest. These
//! ordinal-only contracts use the pre-20000 #164 ABI with seven arguments.
//! Declarations and example calls:
//! https://gist.github.com/ADeltaX/aea6aac248604d0cb7d423a61b06e247
//! https://blog.adeltax.com/dwm-thumbnails-but-with-idcompositionvisual/
//!
//! The source is always a guest GDI backing store. Committed placements
//! come from the matching native DirectComposition device and target.
//! Neither host windows nor another user's desktop can enter this path.

use super::super::{cloaked, setting, DWMWA_EXCLUDED_FROM_PEEK};
use super::*;
use crate::misc::dcomp::shared::{create_shared_visual, Placement, SharedVisual};
use crate::misc::win32u::shared296::VisualReaderLease;
use std::ffi::c_void;

const _: () = assert!(crate::teb::OS_BUILD < 20000);

#[derive(Clone)]
enum Backing {
    DComp(SharedVisual),
    Direct(Arc<VisualReaderLease>),
}

#[derive(Clone)]
pub(super) struct Link {
    backing: Backing,
    desktop: Option<Arc<Desktop>>,
}

impl Link {
    pub(super) fn dcomp(visual: SharedVisual, desktop: bool) -> Self {
        Self {
            backing: Backing::DComp(visual),
            desktop: desktop.then(|| Arc::new(Desktop::default())),
        }
    }

    pub(super) fn direct(lease: Arc<VisualReaderLease>, desktop: bool) -> Self {
        Self {
            backing: Backing::Direct(lease),
            desktop: desktop.then(|| Arc::new(Desktop::default())),
        }
    }

    pub(super) fn live(&self) -> bool {
        match &self.backing {
            Backing::DComp(visual) => visual.live(),
            Backing::Direct(lease) => lease.active(),
        }
    }

    pub(super) fn on_desktop(&self) -> bool {
        self.desktop.is_some()
    }

    pub(super) fn compose_placement(
        &self,
        handle: usize,
        dest_hwnd: usize,
    ) -> Option<Option<Placement>> {
        match &self.backing {
            Backing::DComp(visual) => {
                Some(Some(visual.placement(handle).filter(|p| p.hwnd == dest_hwnd)?))
            }
            Backing::Direct(lease) => lease.active().then_some(None),
        }
    }

    pub(super) fn release_lease(&self) {
        if let Backing::Direct(lease) = &self.backing {
            lease.release();
        }
    }

    pub(super) fn direct_lease(&self) -> Option<&Arc<VisualReaderLease>> {
        match &self.backing {
            Backing::Direct(lease) => Some(lease),
            Backing::DComp(_) => None,
        }
    }

    pub(super) unsafe fn draw_desktop(
        &self,
        dest: usize,
        dc: usize,
        area: RECT,
        opacity: u8,
    ) -> bool {
        let Some(desktop) = &self.desktop else {
            return false;
        };
        desktop.draw(dest, dc, area, opacity)
    }
}

fn outputs_disjoint<A, B>(a: *mut A, b: *mut B) -> bool {
    let (start, end) = (a as usize, b as usize);
    start.saturating_add(std::mem::size_of::<A>()) <= end
        || end.saturating_add(std::mem::size_of::<B>()) <= start
}

unsafe fn create(
    destination: HWND,
    source: HWND,
    options: Options,
    device: *mut c_void,
    visual_out: *mut *mut c_void,
    handle_out: *mut usize,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if !record::valid(visual_out, true)
        || !record::valid(handle_out, true)
        || !outputs_disjoint(visual_out, handle_out)
        || source == destination
    {
        return E_INVALIDARG;
    }
    let (Some(dest), Some(source)) = (Endpoint::capture(destination), Endpoint::capture(source))
    else {
        return E_INVALIDARG;
    };
    let Some(target) = dest.window() else {
        return E_INVALIDARG;
    };
    let desktop = source.hwnd == window::DESKTOP_HWND;
    let input = source.window();
    if !desktop && input.is_none() {
        return E_INVALIDARG;
    }
    if target.data().native || input.as_ref().is_some_and(|w| w.data().native) {
        log::warn!("DWM shared visual needs guest GDI source and destination");
        return E_NOTIMPL;
    }
    let mut inserted = None;
    for _ in 0..64 {
        let candidate = match allocate_candidate_handle() {
            Ok(h) => h,
            Err(hr) => return hr,
        };
        let (visual, shared_visual) = match create_shared_visual(device, candidate) {
            Ok(result) => result,
            Err(hr) => return hr,
        };
        let thumbnail = Thumbnail::new(
            dest.clone(),
            source.clone(),
            options,
            Some(Link::dcomp(shared_visual, desktop)),
        );
        let identity = thumbnail.identity;
        match try_insert_at(candidate, thumbnail) {
            Ok(()) => {
                inserted = Some((candidate, identity, visual));
                break;
            }
            Err(InsertError::Collision) => {
                drop(visual);
            }
            Err(InsertError::Full) => {
                drop(visual);
                return E_OUTOFMEMORY;
            }
        }
    }
    let Some((handle, identity, visual)) = inserted else {
        return E_OUTOFMEMORY;
    };
    if !dest.valid() || !source.valid() {
        remove_by_identity(handle, identity);
        drop(visual);
        return E_INVALIDARG;
    }
    if record::output(visual_out, visual.as_ptr()).is_err()
        || record::output(handle_out, handle).is_err()
    {
        let _ = record::output(visual_out, std::ptr::null_mut::<c_void>());
        remove_by_identity(handle, identity);
        drop(visual);
        return E_INVALIDARG;
    }
    let _ = visual.into_raw(); // caller owns the reference
    if options.visible && options.opacity != 0 {
        if let (Some(src), Some(r)) = (input, options.bounds(&target)) {
            iconic::request_thumbnail(&src, r);
        }
    }
    S_OK
}

pub(in crate::misc::dwmapi) unsafe extern "win64" fn DwmpCreateSharedThumbnailVisual(
    destination: HWND,
    source: HWND,
    flags: DWORD,
    properties: *const u8,
    device: *mut c_void,
    visual: *mut *mut c_void,
    handle: *mut usize,
) -> HRESULT {
    if !matches!(flags, 0 | 2) || source as usize == window::DESKTOP_HWND {
        return E_INVALIDARG;
    }
    let Ok(mut changes) = record::input(properties.cast::<ThumbnailProperties>()) else {
        return E_INVALIDARG;
    };
    // The private ENABLE3D / DISABLE3D hints are accepted for planar
    // content only. A non-planar graph fails at Commit, never flattened.
    if changes.flags & 0x0c00_0000 == 0x0c00_0000 {
        return E_INVALIDARG;
    }
    changes.flags &= !0x0c00_0000;
    let Some(options) = Options::default().merge(changes) else {
        return E_INVALIDARG;
    };
    create(destination, source, options, device, visual, handle)
}

pub(in crate::misc::dwmapi) unsafe extern "win64" fn DwmpCreateSharedVirtualDesktopVisual(
    destination: HWND,
    device: *mut c_void,
    visual: *mut *mut c_void,
    handle: *mut usize,
) -> HRESULT {
    create(
        destination,
        window::DESKTOP_HWND as HWND,
        Options::default(),
        device,
        visual,
        handle,
    )
}

#[derive(Default)]
struct Desktop {
    include: Vec<Endpoint>,
    exclude: Vec<Endpoint>,
}

unsafe fn window_list(
    list: *const HWND,
    count: u32,
    require_live: bool,
) -> Result<Vec<Endpoint>, HRESULT> {
    if count > 4096 || (count != 0 && list.is_null()) {
        return Err(E_INVALIDARG);
    }
    let mut result = Vec::new();
    for i in 0..count as usize {
        let Some(addr) = (list as usize).checked_add(i * std::mem::size_of::<HWND>()) else {
            return Err(E_INVALIDARG);
        };
        let hwnd = record::input(addr as *const HWND)?;
        if let Some(w) = Endpoint::capture(hwnd) {
            result.push(w);
        } else if require_live {
            return Err(E_INVALIDARG);
        }
    }
    Ok(result)
}

pub(in crate::misc::dwmapi) unsafe extern "win64" fn DwmpUpdateSharedVirtualDesktopVisual(
    handle: usize,
    include: *const HWND,
    included: u32,
    exclude: *const HWND,
    excluded: u32,
    source: *mut RECT,
    size: *mut [i32; 2],
) -> HRESULT {
    if !record::valid(source, true) || !record::valid(size, true) || !outputs_disjoint(source, size)
    {
        return E_INVALIDARG;
    }
    let Some(snapshot) = lookup(handle).filter(|t| t.link.as_ref().is_some_and(Link::on_desktop))
    else {
        return E_INVALIDARG;
    };
    let (Ok(include), Ok(exclude)) = (
        window_list(include, included, true),
        window_list(exclude, excluded, false),
    ) else {
        return E_INVALIDARG;
    };
    let screen = misc::virtual_screen();
    if !valid_region(screen) {
        return E_INVALIDARG;
    }
    let extent = [screen.width(), screen.height()];
    let mut replacement = Some(Arc::new(Desktop { include, exclude }));
    let mut retired = None;
    let hr = {
        let mut all = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(thumb) = all.get_mut(&handle) {
            if thumb.identity != snapshot.identity {
                E_INVALIDARG
            } else if let Some(link) = &mut thumb.link {
                if !link.live() || !link.on_desktop() {
                    E_INVALIDARG
                } else if record::output(source, screen).is_err()
                    || record::output(size, extent).is_err()
                {
                    E_INVALIDARG
                } else {
                    retired = link.desktop.take();
                    link.desktop = replacement.take();
                    thumb.options.destination = Some(RECT::new(0, 0, extent[0], extent[1]));
                    thumb.options.visible = true;
                    S_OK
                }
            } else {
                E_INVALIDARG
            }
        } else {
            E_INVALIDARG
        }
    };
    drop(replacement);
    drop(retired);
    drop(snapshot);
    hr
}

impl Desktop {
    unsafe fn draw(&self, dest: usize, dc: usize, area: RECT, opacity: u8) -> bool {
        let screen = misc::virtual_screen();
        if !valid_region(screen) || !valid_region(area) {
            return true;
        }
        let contains = |list: &[Endpoint], w: &Arc<window::Window>| {
            list.iter()
                .any(|item| item.owner.as_ptr() == Arc::as_ptr(w))
        };
        let screen_w = screen.width() as i64;
        let screen_h = screen.height() as i64;
        let area_w = area.width() as i64;
        let area_h = area.height() as i64;
        // USER32 stores the topmost first. Render the background windows
        // first and skip the destination even if explicitly requested.
        for hwnd in window::top_level_windows().into_iter().rev() {
            if hwnd == dest
                || window::IsWindowVisible(hwnd as HWND) == FALSE
                || window::IsIconic(hwnd as HWND) != FALSE
            {
                continue;
            }
            let Some(win) = live_window(hwnd as HWND) else {
                continue;
            };
            if win.data().native
                || cloaked(&win) != 0
                || setting(&win, DWMWA_EXCLUDED_FROM_PEEK).is_some_and(|v| v != 0)
                || (!self.include.is_empty() && !contains(&self.include, &win))
                || contains(&self.exclude, &win)
            {
                continue;
            }
            let Some(bounds) = window::window_rect_screen(hwnd) else {
                continue;
            };
            if !valid_region(bounds) {
                continue;
            }
            let left = bounds.left.max(screen.left);
            let top = bounds.top.max(screen.top);
            let right = bounds.right.min(screen.right);
            let bottom = bounds.bottom.min(screen.bottom);
            if left >= right || top >= bottom {
                continue;
            }
            let source = RECT::new(
                left - bounds.left,
                top - bounds.top,
                right - bounds.left,
                bottom - bounds.top,
            );
            let x = |i: i32| {
                (area.left as i64 + (i as i64 - screen.left as i64) * area_w / screen_w) as i32
            };
            let y = |i: i32| {
                (area.top as i64 + (i as i64 - screen.top as i64) * area_h / screen_h) as i32
            };
            let target = RECT::new(x(left), y(top), x(right), y(bottom));
            if !valid_region(target) {
                continue;
            }
            let input = window::GetWindowDC(hwnd as HWND);
            if input == 0 {
                return false;
            }
            let ok = blend(dc, target, input, source, opacity, false);
            window::ReleaseDC(hwnd as HWND, input);
            if !ok {
                return false;
            }
        }
        true
    }
}
