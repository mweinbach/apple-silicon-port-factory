//! Contact feedback for the virtual USER32 pointer queue. Only touch and
//! pen IDs from an actual delivered frame are eligible. The guest GL /
//! Metal and native OS cursors remain independent of these GDI overlays.
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmshowcontact

use super::*;
use crate::user32::input;
use std::time::Instant;

const DOWN: u32 = 1;
const UP: u32 = 2;
const DRAG: u32 = 4;
const HOLD: u32 = 8;
const PEN_BARREL: u32 = 16;
const ALL: u32 = DOWN | UP | DRAG | HOLD | PEN_BARREL;
const POINTER_NEW: u32 = 1;
const POINTER_CONTACT: u32 = 4;
const POINTER_CANCELLED: u32 = 0x8000;
const POINTER_DOWN: u32 = 0x10000;
const POINTER_UP: u32 = 0x40000;

#[derive(Clone, Copy)]
struct Sample {
    frame: u32,
    flags: u32,
    source: usize,
    target: usize,
    x: i32,
    y: i32,
    barrel: bool,
}

unsafe fn sample(id: u32) -> Option<Sample> {
    // Win64 POINTER_INFO. Read a local copy so composition never retains
    // any address supplied by an input provider or a guest.
    let mut data = [0u32; 24];
    if input::GetPointerInfo(id, data.as_mut_ptr().cast()) == FALSE
        || !matches!(data[0], 2 | 3)
        || data[1] != id
        || data[3] & POINTER_CANCELLED != 0
        || data[3] & (POINTER_CONTACT | POINTER_UP) == 0
    {
        return None;
    }
    let mut pen = [0u32; 30];
    let barrel = data[0] == 3
        && input::GetPointerPenInfo(id, pen.as_mut_ptr().cast()) != FALSE
        && pen[24] & 1 != 0;
    let handle = |i: usize| data[i] as usize | ((data[i + 1] as usize) << 32);
    Some(Sample {
        frame: data[2],
        flags: data[3],
        source: handle(4),
        target: handle(6),
        x: data[8] as i32,
        y: data[9] as i32,
        barrel,
    })
}

#[derive(Clone)]
struct Feedback {
    owner: Weak<window::Window>,
    sample: Sample,
    mask: u32,
    start: Instant,
}

impl Feedback {
    fn active(&self, now: Sample) -> u32 {
        if now.target != self.sample.target
            || now.source != self.sample.source
            || (now.frame != self.sample.frame && now.flags & POINTER_NEW != 0)
        {
            return 0;
        }
        let mut events = 0;
        if now.flags & POINTER_UP != 0 {
            events |= UP;
        } else if now.flags & POINTER_DOWN != 0 {
            events |= DOWN;
        } else if now.x != self.sample.x || now.y != self.sample.y {
            events |= DRAG;
        } else {
            events |= HOLD;
        }
        if now.barrel {
            events |= PEN_BARREL;
        }
        events & self.mask
    }
}

static FEEDBACK: LazyLock<Mutex<HashMap<u32, Feedback>>> = LazyLock::new(Default::default);

pub(super) fn forget_window(hwnd: usize) {
    FEEDBACK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, v| v.sample.target != hwnd);
}

pub unsafe extern "win64" fn DwmShowContact(pointer_id: DWORD, show: u32) -> HRESULT {
    if pointer_id <= 1 || (show != u32::MAX && show & !ALL != 0) {
        return E_INVALIDARG;
    }
    let saved = crate::teb::last_error();
    let current = sample(pointer_id);
    crate::teb::set_last_error(saved);
    let Some(sample) = current else {
        return E_INVALIDARG;
    };
    let Some(w) = live_window(sample.target as HWND) else {
        return E_INVALIDARG;
    };
    let mut entries = FEEDBACK.lock().unwrap_or_else(|e| e.into_inner());
    if show == 0 {
        entries.remove(&pointer_id);
    } else {
        entries.insert(
            pointer_id,
            Feedback {
                owner: Arc::downgrade(&w),
                sample,
                mask: show & ALL,
                start: Instant::now(),
            },
        );
    }
    S_OK
}

// Use a small guest-color contact ring. While PrintWindow snapshots are
// requested, sample the live frame position and animate the initial pulse.
// The native desktop's system-wide touch visualization is never changed.
unsafe fn draw(dc: usize, hwnd: usize, point: Sample, flags: u32, millis: u128) -> bool {
    let Some(origin) = window::client_origin_screen(hwnd) else {
        return true;
    };
    let pulse = (millis.min(150) / 25) as i32;
    let radius = if flags & PEN_BARREL != 0 {
        5
    } else if flags & DOWN != 0 {
        12 - pulse
    } else if flags & UP != 0 {
        6 + pulse
    } else if flags & DRAG != 0 {
        4
    } else {
        8
    };
    let x = point.x.saturating_sub(origin.x);
    let y = point.y.saturating_sub(origin.y);
    let Some((w, h)) = window::client_size(hwnd) else {
        return true;
    };
    if x < -radius || y < -radius || x >= w.saturating_add(radius) || y >= h.saturating_add(radius)
    {
        return true;
    }
    let rect = RECT::new(
        x - radius,
        y - radius,
        x.saturating_add(radius + 1),
        y.saturating_add(radius + 1),
    );
    let [r, g, b, _] = misc::GetSysColor(13).to_le_bytes();
    let mut pixels = Vec::new();
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let distance = dx * dx + dy * dy;
            let alpha = if distance > radius * radius {
                0
            } else if distance >= (radius - 2) * (radius - 2) {
                224u8
            } else {
                64
            };
            let premul = |channel: u8| ((u32::from(channel) * u32::from(alpha) + 127) / 255) as u8;
            pixels.extend_from_slice(&[premul(b), premul(g), premul(r), alpha]);
        }
    }
    let extent = 2 * radius + 1;
    thumbnail::draw_bgra(dc, rect, extent, extent, Arc::new(pixels), 255)
}

pub(super) unsafe fn compose(w: &window::Window, dc: usize) -> bool {
    let items = FEEDBACK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, feedback)| std::ptr::eq(feedback.owner.as_ptr(), w))
        .map(|(&id, feedback)| (id, feedback.clone()))
        .collect::<Vec<_>>();
    for (id, feedback) in items {
        if crate::misc::win32u::visual297::is_contact_hidden(id) {
            continue;
        }
        let Some(current) = sample(id) else { continue };
        let events = feedback.active(current);
        if events != 0
            && !draw(
                dc,
                w.hwnd,
                current,
                events,
                feedback.start.elapsed().as_millis(),
            )
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_state_tracks_device_frame_and_event_masks() {
        let mut s = Sample {
            frame: 20,
            flags: POINTER_DOWN,
            source: 4,
            target: 91,
            x: 20,
            y: 60,
            barrel: false,
        };
        let mut f = Feedback {
            owner: Weak::new(),
            sample: s,
            mask: ALL,
            start: Instant::now(),
        };
        assert_eq!(f.active(s), DOWN);
        s.flags = POINTER_CONTACT;
        assert_eq!(f.active(s), HOLD);
        s.x += 1;
        assert_eq!(f.active(s), DRAG);
        s.barrel = true;
        f.mask = PEN_BARREL;
        assert_eq!(f.active(s), PEN_BARREL);
        s.flags = POINTER_UP;
        s.barrel = false;
        assert_eq!(f.active(s), 0);
        f.mask = ALL;
        assert_eq!(f.active(s), UP);
        s.frame += 1;
        s.flags = POINTER_NEW | POINTER_DOWN;
        assert_eq!(f.active(s), 0);
        s.source += 1;
        s.flags = POINTER_CONTACT;
        assert_eq!(f.active(s), 0);
        unsafe {
            crate::teb::set_last_error(0x5a5a5a5a);
            assert_eq!(DwmShowContact(0, ALL), E_INVALIDARG);
            assert_eq!(DwmShowContact(1, 0), E_INVALIDARG);
            assert_eq!(DwmShowContact(u32::MAX, u32::MAX), E_INVALIDARG);
            assert_eq!(DwmShowContact(2, 0x20), E_INVALIDARG);
            assert_eq!(crate::teb::last_error(), 0x5a5a5a5a);
        }
    }
}
