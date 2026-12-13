// SPDX-License-Identifier: LGPL-2.1-or-later
// Preview geometry adapted from Wine 12.0-rc2 dlls/msi/dialog.c.
// Copyright 2005 Mike McCormack and Aric Stewart for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Only standard USER32 classes are emitted. No command, script, resource,
//! callback address or custom window class is obtained from an MSI file.

use super::*;
use crate::misc::gdi32;
use crate::user32::{dialog, misc, window, RECT};
use model::{Kind, Model};
use std::ptr::null_mut;
use std::sync::atomic::AtomicUsize;
use std::sync::Weak;

// An application can destroy a preview through USER32. Bind the saved
// ownership token to this exact window lifetime, not a recycled handle.
type Owners = HashMap<usize, Weak<AtomicUsize>>;
fn owners() -> &'static Mutex<Owners> {
    static ACTIVE: OnceLock<Mutex<Owners>> = OnceLock::new();
    ACTIVE.get_or_init(Default::default)
}

fn destroyed(hwnd: usize) {
    if let Some(slot) = owners()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd)
    {
        if let Some(slot) = slot.upgrade() {
            slot.store(0, Ordering::Release);
        }
    }
}

struct Owned(Arc<AtomicUsize>);
impl Owned {
    fn get(&self) -> HWND {
        self.0.load(Ordering::Acquire) as HWND
    }

    unsafe fn create(model: &Model, parent: HWND) -> Option<Self> {
        let template = template(model, parent)?;
        let hwnd = dialog::create_modeless_dialog(
            null_mut(),
            template.as_ptr(),
            template.len(),
            parent,
            0,
            0,
        );
        if hwnd.is_null() {
            return None;
        }
        let owned = Self(Arc::new(AtomicUsize::new(hwnd as usize)));
        if !dialog::set_dialog_cleanup(hwnd as usize, destroyed) {
            return None;
        }
        owners()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(hwnd as usize, Arc::downgrade(&owned.0));
        // USER32 permits a partially populated dialog on a child creation
        // failure. A preview must fail instead of displaying a partial UI.
        for control in &model.items {
            if dialog::GetDlgItem(hwnd, control.id as i32).is_null() {
                return None;
            }
        }
        Some(owned)
    }

    unsafe fn show(&self) -> Option<()> {
        let hwnd = self.get();
        if hwnd.is_null() {
            return None;
        }
        window::ShowWindow(hwnd, window::SW_SHOWNOACTIVATE);
        (!self.get().is_null() && window::IsWindow(hwnd) != FALSE).then_some(())
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        let hwnd = self.get();
        if !hwnd.is_null() {
            unsafe {
                window::DestroyWindow(hwnd);
            }
        }
    }
}

struct Board {
    host_id: i32,
    host: usize,
    panel: Option<Owned>,
}

pub(super) struct Active {
    dialog: Owned,
    boards: HashMap<String, Board>,
}
impl Active {
    pub(super) unsafe fn open(model: &Model) -> Option<Self> {
        let dialog = Owned::create(model, null_mut())?;
        let mut boards = HashMap::new();
        for item in &model.items {
            if item.kind == Kind::Billboard {
                let host_id = item.id as i32;
                let host = dialog::GetDlgItem(dialog.get(), host_id);
                if host.is_null() {
                    return None;
                }
                boards.insert(
                    item.name.clone(),
                    Board {
                        host_id,
                        host: host as usize,
                        panel: None,
                    },
                );
            }
        }
        dialog.show()?;
        Some(Self { dialog, boards })
    }

    pub(super) unsafe fn billboard(&mut self, name: &str, model: Option<&Model>) -> Option<()> {
        let board = self.boards.get_mut(name)?;
        let top = self.dialog.get();
        if top.is_null() || dialog::GetDlgItem(top, board.host_id) as usize != board.host {
            return None;
        }
        let new = match model {
            Some(model) => Some(Owned::create(model, board.host as HWND)?),
            None => None,
        };
        drop(board.panel.take());
        if let Some(new) = new {
            new.show()?;
            board.panel = Some(new);
        }
        Some(())
    }

    #[cfg(test)]
    pub(super) fn window(&self, billboard: Option<&str>) -> Option<HWND> {
        let hwnd = match billboard {
            None => self.dialog.get(),
            Some(key) => self.boards.get(key)?.panel.as_ref()?.get(),
        };
        (!hwnd.is_null()).then_some(hwnd)
    }
}

// Installer units are twelfths of the height of 10-point MS Sans Serif
// (Microsoft Learn, Position Control Attribute). USER32 dialog units instead
// use the horizontal alphabet average / 4 and height / 8. Measure the same
// font used by the generated DS_SETFONT template.
const FACE: &str = "MS Sans Serif";
unsafe fn font_metrics() -> Option<(i32, i32)> {
    let dpi = window::GetDpiForSystem();
    let pixels = i32::try_from((10u64 * u64::from(dpi) + 36) / 72).ok()?;
    if pixels == 0 {
        return None;
    }
    let mut font = [0u8; 92];
    font[..4].copy_from_slice(&(-pixels).to_le_bytes());
    font[23] = 1;
    font[26] = 2;
    for (dst, value) in font[28..].chunks_exact_mut(2).zip(FACE.encode_utf16()) {
        dst.copy_from_slice(&value.to_le_bytes());
    }
    let dc = gdi32::CreateCompatibleDC(0);
    if dc == 0 {
        return None;
    }
    let handle = gdi32::CreateFontIndirectW(font.as_ptr());
    let mut height = 0;
    let mut width = 0;
    if handle != 0 {
        let old = gdi32::SelectObject(dc, handle);
        width = gdi32::GdiGetCharDimensions(dc, null_mut(), &mut height);
        if old != 0 {
            gdi32::SelectObject(dc, old);
        }
    }
    gdi32::DeleteDC(dc);
    if handle != 0 {
        gdi32::DeleteObject(handle);
    }
    (width > 0 && height > 0).then_some((width, height))
}

fn string(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
}

fn scaled(value: i32, numerator: i32, denominator: i32) -> Option<i32> {
    if denominator <= 0 {
        return None;
    }
    let value = i64::from(value) * i64::from(numerator);
    let adjustment = value.signum() * i64::from(denominator / 2);
    i32::try_from((value + adjustment) / i64::from(denominator)).ok()
}

unsafe fn template(model: &Model, parent: HWND) -> Option<Vec<u8>> {
    let (width, height) = font_metrics()?;
    let pixels = |v| scaled(v, height, 12);
    let x = |v| -> Option<i16> { i16::try_from(scaled(v, 4, width)?).ok() };
    let y = |v| -> Option<i16> { i16::try_from(scaled(v, 8, height)?).ok() };
    // Build while hidden. The root is shown without activation only after
    // the class and child checks have completed. A nested billboard is a
    // child dialog with bounds relative to its own control's client area.
    let (style, bounds) = if parent.is_null() {
        let style = 0x00c8_0040u32 | if model.minimize { 0x0002_0000 } else { 0 };
        let cx = pixels(model.size[0])?;
        let cy = pixels(model.size[1])?;
        let left = scaled(misc::GetSystemMetrics(0), model.center[0], 100)?.checked_sub(cx / 2)?;
        let top = scaled(misc::GetSystemMetrics(1), model.center[1], 100)?.checked_sub(cy / 2)?;
        (style, [x(left)?, y(top)?, x(cx)?, y(cy)?])
    } else {
        let mut rect = RECT::new(0, 0, 0, 0);
        if window::GetClientRect(parent, &mut rect) == FALSE {
            return None;
        }
        (0x4000_0440u32, [0, 0, x(rect.width())?, y(rect.height())?])
    };
    let mut bytes = Vec::new();
    bytes.extend(style.to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    bytes.extend((model.items.len() as u16).to_le_bytes());
    bytes.extend(bounds.into_iter().flat_map(i16::to_le_bytes));
    bytes.extend([0u8; 4]); // no menu, standard dialog class
    string(&mut bytes, &model.title);
    bytes.extend(10u16.to_le_bytes());
    string(&mut bytes, FACE);
    for item in &model.items {
        while bytes.len() % 4 != 0 {
            bytes.push(0);
        }
        bytes.extend(item.style.to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
        for (index, &v) in item.xywh.iter().enumerate() {
            let dlu = if index % 2 == 0 {
                x(pixels(v)?)?
            } else {
                y(pixels(v)?)?
            };
            bytes.extend(dlu.to_le_bytes());
        }
        bytes.extend(item.id.to_le_bytes());
        bytes.extend(0xffffu16.to_le_bytes());
        let atom = if item.kind == Kind::Button {
            0x80u16
        } else {
            0x82u16
        };
        bytes.extend(atom.to_le_bytes());
        string(&mut bytes, &item.caption);
        bytes.extend(0u16.to_le_bytes());
    }
    Some(bytes)
}
