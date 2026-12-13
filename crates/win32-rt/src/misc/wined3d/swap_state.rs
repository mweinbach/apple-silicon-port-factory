//! Swapchain window and mode ownership. Adapted from Wine 12
//! dlls/wined3d/swapchain.c (LGPL-2.1-or-later). Display changes and
//! window moves use the runtime's guest USER32 model.
use super::*;
use crate::user32::window;
use crate::user32::RECT;

pub(super) const MODE_SWITCH: u32 = 0x1000;
pub(super) const IMPLICIT: u32 = 0x10000;
pub(super) const WAITABLE: u32 = 0x400000;
const NO_WINDOW_CHANGES: u32 = 0x40000;
const RESTORE_RECT: u32 = 0x4000;
const CLOSEST: u32 = 0x2000;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) struct ChainDesc {
    pub output: usize,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub count: u32,
    pub bind: u32,
    pub samples: u32,
    pub quality: u32,
    pub effect: u32,
    pub window: usize,
    pub windowed: i32,
    pub auto_depth: i32,
    pub depth_format: u32,
    pub flags: u32,
    pub refresh: u32,
    pub restore: i32,
}
const _: () = assert!(
    std::mem::size_of::<ChainDesc>() == 72 && std::mem::offset_of!(ChainDesc, window) == 40
);

pub(super) struct ChainState {
    pub root: Owned,
    pub desc: ChainDesc,
    pub original: Mode,
    rect: Option<Rect>,
    parent: usize,
    notify: usize,
    attached: bool,
}
pub(super) unsafe fn client(window: usize) -> Option<Rect> {
    let mut rect = [0i32; 4];
    if window == 0 || window::GetClientRect(window as _, rect.as_mut_ptr().cast()) == 0 {
        None
    } else {
        Some(rect)
    }
}
unsafe fn window_rect(window: usize) -> Option<Rect> {
    let mut rect = [0i32; 4];
    if window == 0 || window::GetWindowRect(window as _, rect.as_mut_ptr().cast()) == 0 {
        None
    } else {
        Some(rect)
    }
}
unsafe fn current_mode(out: usize) -> Result<Mode, i32> {
    let mut mode = [0u32; 5];
    let hr = wined3d_output_get_display_mode(out, mode.as_mut_ptr() as usize, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(mode)
    }
}
unsafe fn desktop_rect(out: usize) -> Result<Rect, i32> {
    let mut bytes = [0u8; 96];
    let hr = wined3d_output_get_desc(out, bytes.as_mut_ptr() as usize);
    if hr < 0 {
        return Err(hr);
    }
    Ok(bytes.as_ptr().add(68).cast::<Rect>().read_unaligned())
}
impl ChainState {
    pub unsafe fn new(
        root: usize,
        mut desc: ChainDesc,
        window: usize,
        parent: usize,
        attached: bool,
    ) -> Result<Self, i32> {
        if !owns_adapter(root, wined3d_output_get_adapter(desc.output)) {
            return Err(INVALID);
        }
        let original = current_mode(desc.output)?;
        let notify = if parent == 0 {
            0
        } else {
            read::<usize>(parent)
                .and_then(|ops| read::<usize>(ops))
                .ok_or(INVALID)?
        };
        if desc.windowed != 0 {
            let rect = client(window).unwrap_or([0; 4]);
            if desc.width == 0 {
                desc.width = if rect[2] > 0 { rect[2] as u32 } else { 8 };
            }
            if desc.height == 0 {
                desc.height = if rect[3] > 0 { rect[3] as u32 } else { 8 };
            }
            if desc.format == 0 {
                desc.format = original[3];
            }
        }
        desc.window = window;
        Ok(Self {
            root: Owned::acquire::<Root>(root).ok_or(INVALID)?,
            desc,
            original,
            rect: window_rect(window),
            parent,
            notify,
            attached,
        })
    }
}
impl Drop for ChainState {
    fn drop(&mut self) {
        if self.desc.windowed != 0 {
            return;
        }
        unsafe {
            if self.desc.restore != 0 && self.desc.flags & MODE_SWITCH != 0 {
                wined3d_output_set_display_mode(self.desc.output, 0);
            }
            if self.desc.flags & (RESTORE_RECT | NO_WINDOW_CHANGES) == RESTORE_RECT {
                if let Some(rect) = self.rect {
                    move_window(self.desc.window, rect);
                }
            }
        }
    }
}
pub unsafe extern "win64" fn wined3d_swapchain_state_create(
    desc: usize,
    window: usize,
    root: usize,
    parent: usize,
    dst: usize,
) -> i32 {
    if !output::<usize>(dst) {
        return INVALID;
    }
    let Some(desc) = read::<ChainDesc>(desc) else {
        return INVALID;
    };
    let state = match ChainState::new(root, desc, window, parent, false) {
        Ok(s) => s,
        Err(e) => return e,
    };
    write(dst, create(state));
    S_OK
}
pub unsafe extern "win64" fn wined3d_swapchain_state_destroy(state: usize) {
    if access::<ChainState, _>(state, |s| !s.attached) == Some(true) {
        release::<ChainState>(state);
    }
}
pub unsafe extern "win64" fn wined3d_swapchain_state_get_size(
    state: usize,
    width: usize,
    height: usize,
) {
    access::<ChainState, _>(state, |s| {
        write(width, s.desc.width);
        write(height, s.desc.height);
    });
}
pub unsafe extern "win64" fn wined3d_swapchain_state_is_windowed(state: usize) -> i32 {
    access::<ChainState, _>(state, |s| s.desc.windowed).unwrap_or(0)
}

unsafe fn move_window(hwnd: usize, [x, y, r, b]: Rect) -> i32 {
    if hwnd == 0 || hwnd == window::DESKTOP_HWND {
        return INVALID;
    }
    let (Some(w), Some(h)) = (r.checked_sub(x), b.checked_sub(y)) else {
        return INVALID;
    };
    if w <= 0 || h <= 0 || window::MoveWindow(hwnd as _, x, y, w, h, 1) == 0 {
        return INVALID;
    }
    S_OK
}
unsafe fn mode_change(desc: ChainDesc, mut mode: Mode) -> i32 {
    if desc.flags & CLOSEST != 0 {
        let hr = wined3d_output_find_closest_matching_mode(desc.output, mode.as_mut_ptr() as usize);
        if hr < 0 {
            return hr;
        }
    }
    wined3d_output_set_display_mode(desc.output, mode.as_ptr() as usize)
}

pub unsafe extern "win64" fn wined3d_swapchain_state_resize_target(
    state: usize,
    mode: usize,
) -> i32 {
    let Some(desc) = access::<ChainState, _>(state, |s| s.desc) else {
        return INVALID;
    };
    let Some(mode) = read::<Mode>(mode) else {
        return INVALID;
    };
    if mode[0] > i32::MAX as u32 || mode[1] > i32::MAX as u32 {
        return INVALID;
    }
    let hwnd = desc.window as _;
    if desc.windowed != 0 {
        let Some([x, y, _, _]) = window_rect(desc.window) else {
            return INVALID;
        };
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: mode[0] as i32,
            bottom: mode[1] as i32,
        };
        let style = window::GetWindowLongW(hwnd, -16) as u32;
        let exstyle = window::GetWindowLongW(hwnd, -20) as u32;
        if window::AdjustWindowRectEx(&mut rect, style, 0, exstyle) == 0 {
            return INVALID;
        }
        let (Some(r), Some(b)) = (
            x.checked_add(rect.right.saturating_sub(rect.left)),
            y.checked_add(rect.bottom.saturating_sub(rect.top)),
        ) else {
            return INVALID;
        };
        return move_window(desc.window, [x, y, r, b]);
    }
    if desc.flags & MODE_SWITCH != 0 {
        let hr = mode_change(desc, mode);
        if hr < 0 {
            return hr;
        }
    }
    if desc.flags & NO_WINDOW_CHANGES == 0 {
        let area = match desktop_rect(desc.output) {
            Ok(r) => r,
            Err(e) => return e,
        };
        return move_window(desc.window, area);
    }
    S_OK
}

pub unsafe extern "win64" fn wined3d_swapchain_state_set_fullscreen(
    state: usize,
    desc: usize,
    mode: usize,
) -> i32 {
    let Some(next) = read::<ChainDesc>(desc) else {
        return INVALID;
    };
    let Some(_pin) = Owned::acquire::<ChainState>(state) else {
        return INVALID;
    };
    let Some((old, root, original_rect)) =
        access::<ChainState, _>(state, |s| (s.desc, s.root.key(), s.rect))
    else {
        return INVALID;
    };
    if !owns_adapter(root, wined3d_output_get_adapter(next.output)) {
        return INVALID;
    }
    let supplied = if mode == 0 {
        None
    } else {
        let Some(m) = read::<Mode>(mode) else {
            return INVALID;
        };
        Some(m)
    };
    let fullscreen = next.windowed == 0;
    let change_window = old.flags & NO_WINDOW_CHANGES == 0;
    if fullscreen
        && change_window
        && (old.window == 0
            || window::IsWindow(old.window as _) == 0
            || old.window == window::DESKTOP_HWND)
    {
        return INVALID;
    }
    let switched = old.flags & MODE_SWITCH != 0;
    let effective = ChainDesc {
        output: next.output,
        windowed: next.windowed,
        ..old
    };
    if switched {
        let hr = if supplied.is_some() || fullscreen {
            let display = match next.format {
                BGRA => BGRX,
                117 => 2,
                f => f,
            };
            mode_change(
                effective,
                supplied.unwrap_or([next.width, next.height, next.refresh, display, 0]),
            )
        } else {
            wined3d_restore_display_modes(root)
        };
        if hr < 0 {
            return hr;
        }
    }
    let hr = if fullscreen && change_window {
        match (desktop_rect(next.output), current_mode(next.output)) {
            (Ok([x, y, _, _]), Ok(m)) => move_window(
                old.window,
                [
                    x,
                    y,
                    x.saturating_add(m[0] as i32),
                    y.saturating_add(m[1] as i32),
                ],
            ),
            _ => INVALID,
        }
    } else if !fullscreen && old.windowed == 0 && change_window && old.flags & RESTORE_RECT != 0 {
        original_rect.map_or(S_OK, |r| move_window(old.window, r))
    } else {
        S_OK
    };
    if hr < 0 {
        if switched {
            wined3d_output_set_display_mode(next.output, 0);
        }
        return hr;
    }
    let Some((parent, notify)) = access::<ChainState, _>(state, |s| {
        s.desc.output = next.output;
        s.desc.windowed = next.windowed;
        (s.parent, s.notify)
    }) else {
        return INVALID;
    };
    if old.windowed != next.windowed && notify != 0 {
        crate::call_guest8(
            notify,
            parent as u64,
            next.windowed as u32 as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
    }
    S_OK
}
