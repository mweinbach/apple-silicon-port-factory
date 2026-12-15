//! Process-local guest DWM thumbnails. The display path is the virtual
//! GDI compositor (PrintWindow), separate from the DC owned by a window.
//! Source views are read directly, never by sending PrintWindow to another
//! window, so cycles in the relationship graph cannot recurse.
//!
//! ABI from Wine 12.0-rc2 include/dwmapi.h and Microsoft Learn's
//! DwmRegisterThumbnail, DWM_THUMBNAIL_PROPERTIES, DwmQueryThumbnailSourceSize
//! and DwmUpdateThumbnailProperties. Private #114 / #162 ABI reference:
//! https://gist.github.com/ADeltaX/aea6aac248604d0cb7d423a61b06e247

mod shared;
use super::{composition_enabled, iconic, live_window, record, DWM_E_COMPOSITIONDISABLED};
use crate::misc::dcomp::shared::Placement;
use crate::misc::gdi32 as gdi;
use crate::misc::win32u::shared296::VisualReaderLease;
use crate::ntdll::{STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY};
use crate::types::*;
use crate::user32::{misc, window, ws, RECT};
pub(super) use shared::{
    DwmpCreateSharedThumbnailVisual, DwmpCreateSharedVirtualDesktopVisual,
    DwmpUpdateSharedVirtualDesktopVisual,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

const MAX_THUMBNAILS: usize = 4096;

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
struct ThumbnailProperties {
    flags: u32,
    destination: RECT,
    source: RECT,
    opacity: u8,
    visible: BOOL,
    client_only: BOOL,
}
const _: () = assert!(size_of::<ThumbnailProperties>() == 45);

#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub(crate) destination: Option<RECT>,
    pub(crate) source: Option<RECT>,
    pub(crate) opacity: u8,
    pub(crate) visible: bool,
    pub(crate) client_only: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            destination: None,
            source: None,
            opacity: 255,
            visible: false,
            client_only: false,
        }
    }
}

fn dimensions(r: RECT) -> Option<[i32; 2]> {
    let width = r.right.checked_sub(r.left)?;
    let height = r.bottom.checked_sub(r.top)?;
    (width >= 0 && height >= 0).then_some([width, height])
}

// Limit the work of a GDI composition to the same dimensions and pixel
// count accepted by the runtime's 32-bpp bitmap reader.
pub(crate) fn valid_region(rect: RECT) -> bool {
    dimensions(rect).is_some_and(|[w, h]| {
        w > 0 && h > 0 && w <= 32768 && h <= 32768 && (w as i64) * (h as i64) <= 64 * 1024 * 1024
    })
}

impl Options {
    fn merge(mut self, changes: ThumbnailProperties) -> Option<Self> {
        let mask = changes.flags;
        if mask & !0x1f != 0 {
            return None;
        }
        if mask & 1 != 0 {
            if !valid_region(changes.destination) {
                return None;
            }
            self.destination = Some(changes.destination);
        }
        if mask & 2 != 0 {
            let src = changes.source;
            if !valid_region(src) || src.left < 0 || src.top < 0 {
                return None;
            }
            self.source = Some(src);
        }
        if mask & 4 != 0 {
            self.opacity = changes.opacity;
        }
        if mask & 8 != 0 {
            self.visible = changes.visible != FALSE;
        }
        if mask & 16 != 0 {
            self.client_only = changes.client_only != FALSE;
        }
        Some(self)
    }

    fn bounds(self, dest: &window::Window) -> Option<RECT> {
        self.destination
            .or_else(|| {
                let [w, h] = dimensions(dest.data().client)?;
                Some(RECT::new(0, 0, w, h))
            })
            .filter(|r| valid_region(*r))
    }
}

// Non-desktop HWNDs carry weak identities, so a destroyed or recycled
// window can never silently inherit a thumbnail relationship.
#[derive(Clone)]
pub(crate) struct Endpoint {
    hwnd: usize,
    owner: Weak<window::Window>,
}

impl Endpoint {
    pub(crate) fn desktop() -> Self {
        Self {
            hwnd: window::DESKTOP_HWND,
            owner: Weak::new(),
        }
    }

    pub(crate) fn capture_guest_top_level(hwnd: HWND) -> Result<(Self, Arc<window::Window>), NTSTATUS> {
        if hwnd as usize == window::DESKTOP_HWND {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let Some(win) = live_window(hwnd) else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        let (is_child, is_native) = {
            let d = win.data();
            (d.style & ws::CHILD != 0, d.native)
        };
        if is_child {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if is_native {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let ep = Self {
            hwnd: win.hwnd,
            owner: Arc::downgrade(&win),
        };
        Ok((ep, win))
    }

    fn capture(hwnd: HWND) -> Option<Self> {
        if hwnd as usize == window::DESKTOP_HWND {
            return Some(Self::desktop());
        }
        let win = live_window(hwnd)?;
        if win.data().style & ws::CHILD != 0 {
            return None;
        }
        Some(Self {
            hwnd: win.hwnd,
            owner: Arc::downgrade(&win),
        })
    }

    fn window(&self) -> Option<Arc<window::Window>> {
        let win = live_window(self.hwnd as HWND)?;
        (self.owner.as_ptr() == Arc::as_ptr(&win)).then_some(win)
    }

    pub(crate) fn valid(&self) -> bool {
        self.hwnd == window::DESKTOP_HWND || self.window().is_some()
    }

    fn dead_fast(&self) -> bool {
        self.hwnd != window::DESKTOP_HWND && self.owner.strong_count() == 0
    }

    fn size(&self, client: bool) -> Option<[i32; 2]> {
        if self.hwnd == window::DESKTOP_HWND {
            return dimensions(misc::virtual_screen());
        }
        let win = self.window()?;
        let data = win.data();
        dimensions(if client { data.client } else { data.rect })
    }
}

#[derive(Clone)]
struct Thumbnail {
    identity: u64,
    dest: Endpoint,
    source: Endpoint,
    options: Options,
    link: Option<shared::Link>,
}

impl Thumbnail {
    fn new(dest: Endpoint, source: Endpoint, options: Options, link: Option<shared::Link>) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            identity: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            dest,
            source,
            options,
            link,
        }
    }

    fn dead_fast(&self) -> bool {
        self.dest.dead_fast()
            || self.source.dead_fast()
            || self.link.as_ref().is_some_and(|l| !l.live())
    }
}

pub(crate) struct RetiredThumbnails(Vec<Thumbnail>);

impl RetiredThumbnails {
    pub(crate) fn for_each_lease(&self, mut f: impl FnMut(&Arc<VisualReaderLease>)) {
        for t in &self.0 {
            if let Some(lease) = t.link.as_ref().and_then(shared::Link::direct_lease) {
                f(lease);
            }
        }
    }
}

pub(crate) struct DirectInsertErr {
    pub(crate) status: NTSTATUS,
    pub(crate) retired: RetiredThumbnails,
    _rejected: Thumbnail,
}

enum InsertError {
    Collision,
    Full,
}

// Registration order is also the draw order for overlapping rectangles.
static THUMBNAILS: LazyLock<Mutex<BTreeMap<usize, Thumbnail>>> = LazyLock::new(Default::default);

fn next_handle() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0x4457_4d54_0000_0001);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn drain_dead(all: &mut BTreeMap<usize, Thumbnail>) -> Vec<Thumbnail> {
    let dead: Vec<usize> = all
        .iter()
        .filter_map(|(&k, entry)| entry.dead_fast().then_some(k))
        .collect();
    let mut retired = Vec::with_capacity(dead.len());
    for k in dead {
        if let Some(entry) = all.remove(&k) {
            retired.push(entry);
        }
    }
    retired
}

fn release_thumbnails(retired: Vec<Thumbnail>) {
    for t in &retired {
        if let Some(link) = &t.link {
            link.release_lease();
        }
    }
    drop(retired);
}

fn allocate_candidate_handle() -> Result<usize, HRESULT> {
    let (result, retired) = {
        let mut all = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
        let retired = drain_dead(&mut all);
        let result = if all.len() >= MAX_THUMBNAILS {
            Err(E_OUTOFMEMORY)
        } else {
            let handle = loop {
                let candidate = next_handle();
                if candidate != 0 && !all.contains_key(&candidate) {
                    break candidate;
                }
            };
            Ok(handle)
        };
        (result, retired)
    };
    release_thumbnails(retired);
    result
}

fn try_insert_at(handle: usize, thumb: Thumbnail) -> Result<(), InsertError> {
    let (result, rejected, retired) = {
        let mut all = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
        let retired = drain_dead(&mut all);
        if all.contains_key(&handle) {
            (Err(InsertError::Collision), Some(thumb), retired)
        } else if all.len() >= MAX_THUMBNAILS {
            (Err(InsertError::Full), Some(thumb), retired)
        } else {
            all.insert(handle, thumb);
            (Ok(()), None, retired)
        }
    };
    drop(rejected);
    release_thumbnails(retired);
    result
}

fn insert_native_auto(thumb: Thumbnail) -> Result<usize, HRESULT> {
    let (result, rejected, retired) = {
        let mut all = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
        let retired = drain_dead(&mut all);
        if all.len() >= MAX_THUMBNAILS {
            (Err(E_OUTOFMEMORY), Some(thumb), retired)
        } else {
            let handle = loop {
                let candidate = next_handle();
                if candidate != 0 && !all.contains_key(&candidate) {
                    break candidate;
                }
            };
            all.insert(handle, thumb);
            (Ok(handle), None, retired)
        }
    };
    drop(rejected);
    release_thumbnails(retired);
    result
}

fn remove_by_identity_raw(handle: usize, identity: u64) -> Option<Thumbnail> {
    let mut all = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
    if all.get(&handle).is_some_and(|t| t.identity == identity) {
        all.remove(&handle)
    } else {
        None
    }
}

fn remove_by_identity(handle: usize, identity: u64) {
    if let Some(removed) = remove_by_identity_raw(handle, identity) {
        release_thumbnails(vec![removed]);
    }
}

pub(crate) fn prune_dead_thumbnails() -> RetiredThumbnails {
    let retired = {
        let mut all = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
        drain_dead(&mut all)
    };
    RetiredThumbnails(retired)
}

pub(crate) fn preflight_direct_id(id: usize) -> Result<(), NTSTATUS> {
    let all = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
    if all.contains_key(&id) {
        Err(STATUS_INVALID_PARAMETER)
    } else if all.len() >= MAX_THUMBNAILS {
        Err(STATUS_NO_MEMORY)
    } else {
        Ok(())
    }
}

pub(crate) fn insert_direct_thumbnail(
    id: usize,
    dest: Endpoint,
    source: Endpoint,
    options: Options,
    desktop: bool,
    lease: Arc<VisualReaderLease>,
) -> Result<(u64, RetiredThumbnails), DirectInsertErr> {
    let thumb = Thumbnail::new(dest, source, options, Some(shared::Link::direct(lease, desktop)));
    let identity = thumb.identity;
    let mut all = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
    let retired = drain_dead(&mut all);
    if all.contains_key(&id) {
        drop(all);
        Err(DirectInsertErr {
            status: STATUS_INVALID_PARAMETER,
            retired: RetiredThumbnails(retired),
            _rejected: thumb,
        })
    } else if all.len() >= MAX_THUMBNAILS {
        drop(all);
        Err(DirectInsertErr {
            status: STATUS_NO_MEMORY,
            retired: RetiredThumbnails(retired),
            _rejected: thumb,
        })
    } else {
        all.insert(id, thumb);
        drop(all);
        Ok((identity, RetiredThumbnails(retired)))
    }
}

pub(crate) fn rollback_direct_if_identity(
    handle: usize,
    identity: u64,
) -> Option<RetiredThumbnails> {
    remove_by_identity_raw(handle, identity).map(|t| RetiredThumbnails(vec![t]))
}

pub(crate) fn request_iconic_for_direct(
    dest: &window::Window,
    source: &Arc<window::Window>,
    options: Options,
) {
    if options.visible && options.opacity != 0 {
        if let Some(rect) = options.bounds(dest) {
            iconic::request_thumbnail(source, rect);
        }
    }
}

fn lookup(handle: usize) -> Option<Thumbnail> {
    let thumb = {
        THUMBNAILS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)?
            .clone()
    };
    (thumb.dest.valid()
        && thumb.source.valid()
        && thumb.link.as_ref().is_none_or(shared::Link::live))
    .then_some(thumb)
}

pub(super) fn forget_window(hwnd: usize) {
    let retired = {
        let mut all = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
        let matching: Vec<usize> = all
            .iter()
            .filter_map(|(&k, thumb)| {
                (thumb.dest.hwnd == hwnd || thumb.source.hwnd == hwnd).then_some(k)
            })
            .collect();
        let mut out = Vec::with_capacity(matching.len());
        for k in matching {
            if let Some(entry) = all.remove(&k) {
                out.push(entry);
            }
        }
        out
    };
    release_thumbnails(retired);
}

pub unsafe extern "win64" fn DwmRegisterThumbnail(
    destination: HWND,
    source: HWND,
    out: *mut usize,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if destination == source || !record::valid(out, true) {
        return E_INVALIDARG;
    }
    let (Some(dest), Some(source)) = (Endpoint::capture(destination), Endpoint::capture(source))
    else {
        return E_INVALIDARG;
    };
    let thumb = Thumbnail::new(dest.clone(), source.clone(), Options::default(), None);
    let identity = thumb.identity;
    let handle = match insert_native_auto(thumb) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    if !dest.valid() || !source.valid() || record::output(out, handle).is_err() {
        remove_by_identity(handle, identity);
        return E_INVALIDARG;
    }
    S_OK
}

pub unsafe extern "win64" fn DwmUnregisterThumbnail(handle: usize) -> HRESULT {
    let removed = {
        THUMBNAILS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle)
    };
    if let Some(thumb) = removed {
        release_thumbnails(vec![thumb]);
        S_OK
    } else {
        E_INVALIDARG
    }
}

pub unsafe extern "win64" fn DwmQueryThumbnailSourceSize(
    handle: usize,
    out: *mut [i32; 2],
) -> HRESULT {
    let Some(thumb) = lookup(handle) else {
        return E_INVALIDARG;
    };
    let Some(size) = thumb.source.size(thumb.options.client_only) else {
        return E_INVALIDARG;
    };
    record::output(out, size).map_or_else(|e| e, |()| S_OK)
}

pub(super) unsafe extern "win64" fn DwmpQueryWindowThumbnailSourceSize(
    source: HWND,
    client_only: BOOL,
    out: *mut [i32; 2],
) -> HRESULT {
    let Some(size) = Endpoint::capture(source).and_then(|s| s.size(client_only != FALSE)) else {
        return E_INVALIDARG;
    };
    record::output(out, size).map_or_else(|e| e, |()| S_OK)
}

pub(super) unsafe extern "win64" fn DwmpQueryThumbnailType(
    handle: usize,
    out: *mut u32,
) -> HRESULT {
    let Some(thumb) = lookup(handle) else {
        return E_INVALIDARG;
    };
    let kind = thumb
        .source
        .window()
        .as_deref()
        .map_or(0, iconic::thumbnail_type);
    record::output(out, kind).map_or_else(|e| e, |()| S_OK)
}

pub unsafe extern "win64" fn DwmUpdateThumbnailProperties(
    handle: usize,
    properties: *const u8,
) -> HRESULT {
    let Ok(changes) = record::input(properties.cast::<ThumbnailProperties>()) else {
        return E_INVALIDARG;
    };
    let Some(snapshot) = lookup(handle) else {
        return E_INVALIDARG;
    };
    let dest = snapshot.dest.window();
    let source = snapshot.source.window();
    let desktop = snapshot.link.as_ref().is_some_and(shared::Link::on_desktop);
    if desktop && changes.flags & (2 | 16) != 0 {
        log::warn!("shared desktop cannot crop an individual client area");
        return E_NOTIMPL;
    }
    let guest_surface = dest.as_ref().is_some_and(|w| !w.data().native)
        && (desktop || source.as_ref().is_some_and(|w| !w.data().native));
    let updated = {
        let mut map = THUMBNAILS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(thumb) = map.get_mut(&handle) {
            if thumb.identity != snapshot.identity
                || !thumb.link.as_ref().is_none_or(shared::Link::live)
            {
                Err(E_INVALIDARG)
            } else if let Some(next) = thumb.options.merge(changes) {
                if next.visible && !guest_surface {
                    Err(E_NOTIMPL)
                } else {
                    thumb.options = next;
                    Ok(next)
                }
            } else {
                Err(E_INVALIDARG)
            }
        } else {
            Err(E_INVALIDARG)
        }
    };
    let options = match updated {
        Ok(next) => next,
        Err(hr) => {
            if hr == E_NOTIMPL {
                log::warn!("DwmUpdateThumbnailProperties requires two guest GDI surfaces for visible thumbnails");
            }
            return hr;
        }
    };
    if let (Some(dest), Some(source)) = (dest, source) {
        if options.visible && options.opacity != 0 {
            if let Some(rect) = options.bounds(&dest) {
                iconic::request_thumbnail(&source, rect);
            }
        }
    }
    S_OK
}

pub(super) fn refresh_iconic(source: &Arc<window::Window>) {
    let matches = {
        THUMBNAILS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|t| {
                t.source.owner.as_ptr() == Arc::as_ptr(source)
                    && t.options.visible
                    && t.options.opacity != 0
                    && t.link.as_ref().is_none_or(shared::Link::live)
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    for t in matches {
        if let Some(rect) = t.dest.window().and_then(|w| t.options.bounds(&w)) {
            iconic::request_thumbnail(source, rect);
        }
    }
}

pub(super) unsafe fn blend(
    dest: usize,
    target: RECT,
    src: usize,
    source: RECT,
    opacity: u8,
    alpha: bool,
) -> bool {
    if opacity == 0 {
        return true;
    }
    if !valid_region(target) || !valid_region(source) {
        return false;
    }
    let blend = (u32::from(opacity) << 16) | ((alpha as u32) << 24);
    gdi::GdiAlphaBlend(
        dest,
        target.left,
        target.top,
        target.width(),
        target.height(),
        src,
        source.left,
        source.top,
        source.width(),
        source.height(),
        blend,
    ) != FALSE
}

/// The owned BGRA buffer is a temporary read-only GDI source, retained
/// through the completion of the blit. No handle escapes to the guest.
pub(super) unsafe fn draw_bgra(
    dc: usize,
    target: RECT,
    width: i32,
    height: i32,
    bgra: Arc<Vec<u8>>,
    opacity: u8,
) -> bool {
    let source = RECT::new(0, 0, width, height);
    if !valid_region(source) || bgra.len() != width as usize * height as usize * 4 {
        return false;
    }
    let (src, bitmap) = gdi::create_external_surface_dc(
        width as usize,
        height as usize,
        width as usize * 4,
        bgra.as_ptr() as usize,
        bgra.len(),
        bgra,
    );
    let ok = blend(dc, target, src, source, opacity, true);
    gdi::destroy_external_surface_dc(src, bitmap);
    ok
}

impl Thumbnail {
    unsafe fn draw(&self, dest: &window::Window, dc: usize, placement: Option<Placement>) -> bool {
        let Some(mut target) = self.options.bounds(dest) else {
            return true;
        };
        if let Some(layout) = placement {
            let Some(area) = layout.map(target).filter(|r| valid_region(*r)) else {
                return true;
            };
            target = area;
            if let Some(clip) = layout.clip {
                if clip.left >= clip.right || clip.top >= clip.bottom {
                    return true;
                }
                let saved = gdi::SaveDC(dc);
                if saved == 0 {
                    return false;
                }
                let ok = gdi::IntersectClipRect(dc, clip.left, clip.top, clip.right, clip.bottom)
                    != 0
                    && self.draw_content(dest, dc, target);
                return gdi::RestoreDC(dc, saved) != FALSE && ok;
            }
        }
        self.draw_content(dest, dc, target)
    }

    unsafe fn draw_content(&self, dest: &window::Window, dc: usize, target: RECT) -> bool {
        if let Some(link) = self.link.as_ref().filter(|link| link.on_desktop()) {
            return link.draw_desktop(dest.hwnd, dc, target, self.options.opacity);
        }
        let Some(src) = self.source.window() else {
            return true;
        };
        if super::cloaked(&src) != 0 {
            return true;
        }
        if let Some(bitmap) = iconic::thumbnail(&src) {
            return bitmap.draw(dc, target, self.options.opacity);
        }
        let client_only = self.options.client_only;
        let Some([width, height]) = self.source.size(client_only) else {
            return true;
        };
        let mut source = self
            .options
            .source
            .unwrap_or(RECT::new(0, 0, width, height));
        source.right = source.right.min(width);
        source.bottom = source.bottom.min(height);
        if !valid_region(source) {
            return true;
        }
        let hwnd = src.hwnd as HWND;
        let input = if client_only {
            window::GetDC(hwnd)
        } else {
            window::GetWindowDC(hwnd)
        };
        if input == 0 {
            return false;
        }
        let ok = blend(dc, target, input, source, self.options.opacity, false);
        window::ReleaseDC(hwnd, input);
        ok
    }
}

pub(super) unsafe fn compose(dest: &window::Window, dc: usize) -> bool {
    let candidates = {
        THUMBNAILS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|(&handle, t)| {
                (std::ptr::eq(t.dest.owner.as_ptr(), dest)
                    && t.options.visible
                    && t.options.opacity != 0)
                    .then(|| (handle, t.clone()))
            })
            .collect::<Vec<_>>()
    };
    let mut parts = candidates
        .into_iter()
        .filter_map(|(handle, t)| {
            let placement = match &t.link {
                None => None,
                Some(link) => link.compose_placement(handle, dest.hwnd)?,
            };
            Some((t, placement))
        })
        .collect::<Vec<_>>();
    // Direct handles are caller-selected, so map order is not draw order.
    parts.sort_by_key(|(thumb, placement)| {
        (placement.map_or((1, 0), |p| (if p.topmost { 2 } else { 0 }, p.order)), thumb.identity)
    });
    parts
        .iter()
        .all(|(t, placement)| t.draw(dest, dc, *placement))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dwmapi::{
        compose_client, DwmInvalidateIconicBitmaps, DwmSetIconicLivePreviewBitmap,
        DwmSetIconicThumbnail, DwmSetWindowAttribute, E_HANDLE,
    };
    use std::ptr::{null, null_mut};

    struct Window(HWND);
    impl Window {
        fn new() -> Self {
            let h = window::create_virtual_dialog_hwnd(
                "DwmThumbnailProbe",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let w = window::get(h).unwrap();
            let mut d = w.data();
            d.style = ws::POPUP | ws::VISIBLE;
            d.visible = true;
            d.client = RECT::new(0, 0, 8, 6);
            d.rect = d.client;
            Self(h as HWND)
        }

        fn object(&self) -> Arc<window::Window> {
            window::get(self.0 as usize).unwrap()
        }

        unsafe fn enable_iconic(&self) {
            for attr in [7, 10] {
                let one = 1u32;
                assert_eq!(
                    DwmSetWindowAttribute(self.0, attr, std::ptr::addr_of!(one).cast(), 4),
                    S_OK
                );
            }
        }
    }
    impl Drop for Window {
        fn drop(&mut self) {
            unsafe {
                window::DestroyWindow(self.0);
            }
        }
    }

    unsafe fn dib(width: i32, height: i32, pixel: u32) -> usize {
        let mut info = [0u32; 10];
        info[..4].copy_from_slice(&[40, width as u32, (-height) as u32, 0x0020_0001]);
        let mut bits = null_mut();
        let bitmap = gdi::CreateDIBSection(0, info.as_ptr().cast(), 0, &mut bits, null_mut(), 0);
        assert!(bitmap != 0 && !bits.is_null());
        for i in 0..(width * height) as usize {
            bits.cast::<u32>().add(i).write_unaligned(pixel);
        }
        bitmap
    }

    #[test]
    fn thumbnail_abi_and_lifetime_reject_stale_windows() {
        for (slot, name, ptr) in [
            (
                113,
                "DwmpActivateLivePreview",
                iconic::DwmpActivateLivePreview as *const (),
            ),
            (
                114,
                "DwmpQueryThumbnailType",
                DwmpQueryThumbnailType as *const (),
            ),
            (
                162,
                "DwmpQueryWindowThumbnailSourceSize",
                DwmpQueryWindowThumbnailSourceSize as *const (),
            ),
        ] {
            assert_eq!(crate::lookup_ordinal("dwmapi.dll", slot), Some(ptr));
            assert_eq!(crate::lookup("dwmapi.dll", name), None);
            assert_eq!(crate::lookup("dwmapi.dll", &format!("#{slot}")), None);
        }
        let dest = Window::new();
        let src = Window::new();
        let mut odd = [0x6bu8; 10];
        let p = odd.as_mut_ptr().wrapping_add(1);
        unsafe {
            assert_eq!(DwmRegisterThumbnail(dest.0, dest.0, p.cast()), E_INVALIDARG);
            assert_eq!(
                DwmRegisterThumbnail(dest.0, src.0, null_mut()),
                E_INVALIDARG
            );
            src.object().data().style |= ws::CHILD;
            assert_eq!(DwmRegisterThumbnail(dest.0, src.0, p.cast()), E_INVALIDARG);
            src.object().data().style &= !ws::CHILD;
            assert_eq!(odd, [0x6b; 10]);
            assert_eq!(DwmRegisterThumbnail(dest.0, src.0, p.cast()), S_OK);
            let handle = p.cast::<usize>().read_unaligned();
            assert_ne!(handle, 0);
            assert_eq!(DwmUpdateThumbnailProperties(handle, null()), E_INVALIDARG);
            assert_eq!(DwmQueryThumbnailSourceSize(handle, p.cast()), S_OK);
            assert_eq!(p.cast::<[i32; 2]>().read_unaligned(), [8, 6]);
            src.object().data().rect.right = 11;
            assert_eq!(DwmQueryThumbnailSourceSize(handle, p.cast()), S_OK);
            assert_eq!(p.cast::<[i32; 2]>().read_unaligned(), [11, 6]);
            assert_eq!(
                DwmpQueryWindowThumbnailSourceSize(src.0, TRUE, p.cast()),
                S_OK
            );
            assert_eq!(p.cast::<[i32; 2]>().read_unaligned(), [8, 6]);
            assert_eq!((odd[0], odd[9]), (0x6b, 0x6b));
            let before = odd;
            drop(src);
            assert_eq!(DwmQueryThumbnailSourceSize(handle, p.cast()), E_INVALIDARG);
            assert_eq!(DwmpQueryThumbnailType(handle, p.cast()), E_INVALIDARG);
            assert_eq!(DwmUnregisterThumbnail(handle), E_INVALIDARG);
            assert_eq!(before, odd);
        }
    }

    #[test]
    fn region_merge_overflow_and_one_byte_packing() {
        assert_eq!(std::mem::offset_of!(ThumbnailProperties, visible), 37);
        assert_eq!(std::mem::offset_of!(ThumbnailProperties, client_only), 41);
        let mut props = ThumbnailProperties {
            flags: 8 | 16,
            visible: 1,
            client_only: 1,
            source: RECT::new(i32::MIN, 0, i32::MAX, 1),
            ..Default::default()
        };
        let opts = Options::default().merge(props).unwrap();
        assert_eq!(opts.opacity, 255);
        assert!(opts.visible && opts.client_only);
        props.flags = 2;
        assert!(opts.merge(props).is_none());
        props.flags = 0x20;
        assert!(opts.merge(props).is_none());
        props.flags = 1;
        props.destination = RECT::new(-5, 1, 5, 3);
        let next = opts.merge(props).unwrap();
        assert_eq!(next.destination, Some(RECT::new(-5, 1, 5, 3)));
        assert!(next.visible && next.client_only);
    }

    #[test]
    fn guest_window_dc_and_copied_iconic_pixels_are_composited_independently() {
        let dest = Window::new();
        let src = Window::new();
        unsafe {
            let srcdc = window::GetDC(src.0);
            assert_eq!(gdi::SetPixel(srcdc, 2, 3, 0x00332211), 0x00332211);
            window::ReleaseDC(src.0, srcdc);
            let dc = gdi::CreateCompatibleDC(0);
            let backing = dib(8, 6, 0xff000000);
            let old = gdi::SelectObject(dc, backing);
            let mut handle = 0;
            assert_eq!(DwmRegisterThumbnail(dest.0, src.0, &mut handle), S_OK);
            assert!(compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 1, 1), 0);
            let mut raw = [0x55u8; 47];
            let p = raw.as_mut_ptr().add(1);
            p.cast::<ThumbnailProperties>()
                .write_unaligned(ThumbnailProperties {
                    flags: 31,
                    destination: RECT::new(1, 1, 4, 3),
                    source: RECT::new(2, 3, 3, 4),
                    opacity: 255,
                    visible: 1,
                    client_only: 1,
                });
            assert_eq!(DwmUpdateThumbnailProperties(handle, p), S_OK);
            assert_eq!((raw[0], raw[46]), (0x55, 0x55));
            assert!(compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 0, 1), 0);
            assert_eq!(gdi::GetPixel(dc, 1, 1), 0x00332211);
            assert_eq!(gdi::GetPixel(dc, 3, 2), 0x00332211);
            let image = dib(2, 1, 0xff8899aa);
            assert_eq!(DwmSetIconicThumbnail(src.0, image, 0), E_INVALIDARG);
            src.enable_iconic();
            let mut kind = 999;
            assert_eq!(DwmpQueryThumbnailType(handle, &mut kind), S_OK);
            assert_eq!(kind, 3);
            assert_eq!(DwmSetIconicThumbnail(src.0, image, 2), E_INVALIDARG);
            assert_eq!(DwmSetIconicThumbnail(src.0, image, 0), S_OK);
            assert_eq!(
                DwmSetIconicLivePreviewBitmap(src.0, image, &[3, 2], 0),
                S_OK
            );
            assert_ne!(gdi::DeleteObject(image), FALSE);
            assert_eq!(DwmpQueryThumbnailType(handle, &mut kind), S_OK);
            assert_eq!(kind, 4);
            assert!(compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 1, 1), 0x00aa9988);
            assert_eq!(
                iconic::DwmpActivateLivePreview(TRUE, src.0, null_mut(), 1, 0),
                S_OK
            );
            assert!(compose_client(&src.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 4, 2), 0x00aa9988);
            assert_eq!(
                iconic::DwmpActivateLivePreview(FALSE, src.0, null_mut(), 1, 0),
                S_OK
            );
            assert_eq!(DwmInvalidateIconicBitmaps(src.0), S_OK);
            assert_eq!(DwmpQueryThumbnailType(handle, &mut kind), S_OK);
            assert_eq!(kind, 3);
            assert_eq!(DwmInvalidateIconicBitmaps(null_mut()), E_HANDLE);
            assert_eq!(DwmUnregisterThumbnail(handle), S_OK);
            assert_eq!(DwmUnregisterThumbnail(handle), E_INVALIDARG);
            gdi::SelectObject(dc, old);
            gdi::DeleteObject(backing);
            gdi::DeleteDC(dc);
        }
    }
}
