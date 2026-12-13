//! Iconic bitmap cache and guest preview requests. The caller retains
//! its HBITMAP, while DWM owns a copy until invalidation or window teardown.
//! See Microsoft Learn DwmSetIconicThumbnail, DwmSetIconicLivePreviewBitmap,
//! DwmInvalidateIconicBitmaps and the WM_DWMSENDICONIC* messages.
//! #113 uses the Win10 five-argument ABI, see
//! https://stackoverflow.com/questions/6450223/windows-aero-peek-api

use super::*;
use crate::misc::gdi32 as gdi;
use crate::user32::message;

const WM_DWMSENDICONICTHUMBNAIL: u32 = 0x0323;
const WM_DWMSENDICONICLIVEPREVIEWBITMAP: u32 = 0x0326;

struct Cache {
    owner: Weak<window::Window>,
    requested: Option<[i32; 2]>,
    thumbnail: Option<Arc<Bitmap>>,
    preview: Option<Arc<Bitmap>>,
}

#[derive(Default)]
struct State {
    windows: HashMap<usize, Cache>,
    active: Option<usize>,
}

impl State {
    fn for_window(&mut self, w: &Arc<window::Window>) -> &mut Cache {
        let new = || Cache {
            owner: Arc::downgrade(w),
            requested: None,
            thumbnail: None,
            preview: None,
        };
        let entry = self.windows.entry(w.hwnd).or_insert_with(new);
        if entry.owner.as_ptr() != Arc::as_ptr(w) {
            *entry = new();
        }
        entry
    }

    fn get(&self, w: &window::Window) -> Option<&Cache> {
        self.windows
            .get(&w.hwnd)
            .filter(|item| std::ptr::eq(item.owner.as_ptr(), w))
    }

    fn stop(&mut self) {
        if let Some(hwnd) = self.active.take() {
            if let Some(cache) = self.windows.get_mut(&hwnd) {
                cache.preview = None;
            }
        }
    }
}

static ICONS: LazyLock<Mutex<State>> = LazyLock::new(Default::default);

pub(super) fn forget_window(hwnd: usize) {
    let mut state = ICONS.lock().unwrap_or_else(|e| e.into_inner());
    state.windows.remove(&hwnd);
    if state.active == Some(hwnd) {
        state.active = None;
    }
}

fn enabled(w: &window::Window) -> bool {
    setting(w, DWMWA_HAS_ICONIC_BITMAP).is_some_and(|v| v != 0)
        && setting(w, DWMWA_FORCE_ICONIC_REPRESENTATION).is_some_and(|v| v != 0)
}

pub(super) fn thumbnail_type(w: &window::Window) -> u32 {
    if setting(w, DWMWA_FORCE_ICONIC_REPRESENTATION).is_none_or(|v| v == 0) {
        return 0; // TT_DEFAULT
    }
    if setting(w, DWMWA_HAS_ICONIC_BITMAP).is_some_and(|v| v != 0) {
        if let Some(cache) = ICONS.lock().unwrap_or_else(|e| e.into_inner()).get(w) {
            if cache.thumbnail.is_some() {
                return 4;
            } // TT_BITMAP
            if cache.requested.is_some() {
                return 3;
            } // TT_BITMAPPENDING
        }
    }
    2 // TT_ICONIC
}

pub(super) fn thumbnail(w: &window::Window) -> Option<Arc<Bitmap>> {
    if !enabled(w) {
        return None;
    }
    ICONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(w)?
        .thumbnail
        .clone()
}

pub(super) fn request_thumbnail(w: &Arc<window::Window>, target: RECT) {
    if !enabled(w) {
        return;
    }
    let size = [
        target.width().clamp(1, 65535),
        target.height().clamp(1, 65535),
    ];
    {
        let mut state = ICONS.lock().unwrap_or_else(|e| e.into_inner());
        let cache = state.for_window(w);
        if cache.thumbnail.is_some() || cache.requested.is_some() {
            return;
        }
        cache.requested = Some(size);
    }
    let packed = ((size[0] as usize) << 16) | size[1] as usize;
    if message::post_message(w.hwnd, WM_DWMSENDICONICTHUMBNAIL, 0, packed as LPARAM) == FALSE {
        let mut state = ICONS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.windows.get_mut(&w.hwnd) {
            if entry.owner.as_ptr() == Arc::as_ptr(w) && entry.requested == Some(size) {
                entry.requested = None;
            }
        }
    }
}

pub(super) struct Bitmap {
    bounds: RECT,
    frame: bool,
    bgra: Arc<Vec<u8>>,
}

impl Bitmap {
    unsafe fn snapshot(bitmap: usize, at: [i32; 2], flags: u32) -> Result<Self, HRESULT> {
        if flags & !1 != 0 || bitmap == 0 {
            return Err(E_INVALIDARG);
        }
        gdi::GdiFlush();
        let Some((width, height, 32, bytes)) = gdi::copy_bitmap_bgra(bitmap) else {
            return Err(E_INVALIDARG);
        };
        let [x, y] = at;
        let right = x.checked_add(width as i32).ok_or(E_INVALIDARG)?;
        let bottom = y.checked_add(height as i32).ok_or(E_INVALIDARG)?;
        Ok(Self {
            bounds: RECT::new(x, y, right, bottom),
            frame: flags & 1 != 0,
            bgra: Arc::new(bytes),
        })
    }

    pub(super) unsafe fn draw(&self, dc: usize, target: RECT, opacity: u8) -> bool {
        let (width, height) = (self.bounds.width(), self.bounds.height());
        let ok = thumbnail::draw_bgra(dc, target, width, height, self.bgra.clone(), opacity);
        ok && (!self.frame || misc::FrameRect(dc, &target, misc::GetSysColorBrush(6)) != 0)
    }
}

pub unsafe extern "win64" fn DwmSetIconicThumbnail(
    hwnd: HWND,
    bitmap: usize,
    flags: u32,
) -> HRESULT {
    let Some(w) = live_window(hwnd) else {
        return E_HANDLE;
    };
    if !enabled(&w) {
        return E_INVALIDARG;
    }
    let image = match Bitmap::snapshot(bitmap, [0, 0], flags) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let mut state = ICONS.lock().unwrap_or_else(|e| e.into_inner());
    let cache = state.for_window(&w);
    if cache
        .requested
        .is_some_and(|[x, y]| image.bounds.width() > x || image.bounds.height() > y)
    {
        return E_INVALIDARG;
    }
    cache.thumbnail = Some(Arc::new(image));
    cache.requested = None;
    S_OK
}

pub unsafe extern "win64" fn DwmSetIconicLivePreviewBitmap(
    hwnd: HWND,
    bitmap: usize,
    point: *const [i32; 2],
    flags: u32,
) -> HRESULT {
    let Some(w) = live_window(hwnd) else {
        return E_HANDLE;
    };
    if !enabled(&w) {
        return E_INVALIDARG;
    }
    let offset = if point.is_null() {
        [0, 0]
    } else {
        match record::input(point) {
            Ok(at) => at,
            Err(hr) => return hr,
        }
    };
    let image = match Bitmap::snapshot(bitmap, offset, flags) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let area = {
        let data = w.data();
        if image.frame {
            data.rect
        } else {
            data.client
        }
    };
    if image.bounds.width() > area.width() || image.bounds.height() > area.height() {
        return E_INVALIDARG;
    }
    ICONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .for_window(&w)
        .preview = Some(Arc::new(image));
    S_OK
}

pub unsafe extern "win64" fn DwmInvalidateIconicBitmaps(hwnd: HWND) -> HRESULT {
    let Some(w) = live_window(hwnd) else {
        return E_HANDLE;
    };
    if !enabled(&w) {
        return E_INVALIDARG;
    }
    let active = {
        let mut state = ICONS.lock().unwrap_or_else(|e| e.into_inner());
        state.windows.remove(&w.hwnd);
        state.active == Some(w.hwnd)
    };
    thumbnail::refresh_iconic(&w);
    if active {
        message::post_message(w.hwnd, WM_DWMSENDICONICLIVEPREVIEWBITMAP, 0, 0);
    }
    S_OK
}

// The guest preview is composited on demand during PrintWindow. Host
// desktop Peek, window stacking and shell switching have no such surface.
pub(super) unsafe extern "win64" fn DwmpActivateLivePreview(
    on: BOOL,
    hwnd: HWND,
    topmost: HWND,
    mode: u32,
    reserved: usize,
) -> HRESULT {
    if !matches!(mode, 1 | 3) || reserved != 0 {
        return E_INVALIDARG;
    }
    if on == FALSE {
        ICONS.lock().unwrap_or_else(|e| e.into_inner()).stop();
        return S_OK;
    }
    if hwnd.is_null() || !topmost.is_null() {
        log::warn!("DwmpActivateLivePreview requires a single guest preview window");
        return E_NOTIMPL;
    }
    let Some(w) = live_window(hwnd) else {
        return E_HANDLE;
    };
    if !enabled(&w) || w.data().native || setting(&w, DWMWA_DISALLOW_PEEK).is_some_and(|v| v != 0) {
        return E_INVALIDARG;
    }
    let request = {
        let mut state = ICONS.lock().unwrap_or_else(|e| e.into_inner());
        if state.active != Some(w.hwnd) {
            state.stop();
            state.active = Some(w.hwnd);
        }
        state.for_window(&w).preview.is_none()
    };
    if request {
        message::post_message(w.hwnd, WM_DWMSENDICONICLIVEPREVIEWBITMAP, 0, 0);
    }
    S_OK
}

pub(super) unsafe fn compose(w: &window::Window, dc: usize) -> bool {
    let preview = {
        let state = ICONS.lock().unwrap_or_else(|e| e.into_inner());
        if state.active != Some(w.hwnd) {
            return true;
        }
        state.get(w).and_then(|cache| cache.preview.clone())
    };
    preview.is_none_or(|bitmap| bitmap.draw(dc, bitmap.bounds, 255))
}
