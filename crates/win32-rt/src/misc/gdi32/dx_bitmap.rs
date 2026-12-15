//! Stage the primary between Begin and End. A guest can release or replace
//! its VM at any point during drawing. Only the two generation-pinned copies
//! ever dereference the guest's pixels.

use super::*;
use crate::heap::ProcessView;
use crate::misc::win32u::kmt::DxBacking;
use std::sync::atomic::AtomicU64;

struct Surface {
    dx: DxBacking,
    pixels: ProcessView,
    // Odd while drawing. Text layout can drop the object lock; it must not
    // resume writing into a later Begin/End pair on the same bitmap.
    epoch: AtomicU64,
}

fn surface(bm: &BitmapData) -> Option<&Surface> {
    bm.backing.external_owner.as_deref()?.downcast_ref()
}

pub(super) fn accessible(bm: &BitmapData) -> bool {
    surface(bm).is_none_or(|s| s.epoch.load(Ordering::Acquire) & 1 != 0 && s.dx.valid())
}

pub(super) fn active(obj: Option<&Obj>) -> bool {
    matches!(obj, Some(Obj::Bitmap(bm)) if epoch(bm) & 1 != 0)
}

pub(super) fn epoch(bm: &BitmapData) -> u64 {
    surface(bm).map_or(0, |s| s.epoch.load(Ordering::Acquire))
}

pub(super) fn text_guard(
    hdc: usize,
    bm: &BitmapData,
    captured: u64,
) -> Result<Option<batch::Access<'static>>, ()> {
    if surface(bm).is_none() {
        return Ok(None);
    }
    let objects = objs().lock().unwrap();
    if captured & 1 == 0 || epoch(bm) != captured || !accessible(bm) {
        return Err(());
    }
    let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
        return Err(());
    };
    if !matches!(objects.get(&dc.bitmap), Some(Obj::Bitmap(current)) if Arc::ptr_eq(&current.backing, &bm.backing))
    {
        return Err(());
    }
    Ok(Some(objects))
}

pub(super) fn overlaps_active(objects: &HashMap<usize, Obj>, start: usize, len: usize) -> bool {
    objects.values().any(|o| {
        let Obj::Bitmap(other) = o else { return false };
        let Some(t) = surface(other) else {
            return false;
        };
        epoch(other) & 1 != 0
            && start < t.dx.address().saturating_add(other.byte_len)
            && t.dx.address() < start.saturating_add(len)
    })
}

pub(crate) fn create_dx_bitmap(hdc: usize, width: u32, height: u32, dx: DxBacking) -> usize {
    let (width, height) = (width as usize, height as usize);
    let stride = width * 4;
    let Some(byte_len) = stride.checked_mul(height) else {
        return 0;
    };
    if byte_len == 0 || byte_len > 256 * 1024 * 1024 {
        return 0;
    }
    let Some(pixels) = ProcessView::new(byte_len) else {
        return 0;
    };
    let mut objects = objs().lock().unwrap();
    if !matches!(objects.get(&hdc), Some(Obj::Dc(dc))
        if !dc.info_dc && dc.printer.is_none() && dc.meta.is_none())
        || !dx.valid()
    {
        return 0;
    }
    let address = pixels.as_ptr() as usize;
    let owner = Arc::new(Surface {
        dx,
        pixels,
        epoch: AtomicU64::new(0),
    });
    let hbm = NEXT.fetch_add(4, Ordering::Relaxed);
    objects.insert(
        hbm,
        Obj::Bitmap(BitmapData {
            dimension: (0, 0),
            width,
            height,
            bpp: 32,
            planes: 1,
            top_down: true,
            is_dib: false,
            masks: None,
            colors: Arc::default(),
            backing: BitmapBuffer::external(address, Some(owner)),
            stride,
            byte_len,
        }),
    );
    hbm
}

pub(crate) fn begin_dx_rendering(hbm: usize) -> bool {
    let mut objects = objs().lock().unwrap();
    let Some(Obj::Bitmap(bm)) = objects.get(&hbm) else {
        return false;
    };
    let Some(s) = surface(bm) else { return false };
    let Some(hdc) = objects.iter().find_map(|(&h, o)| {
        matches!(o, Obj::Dc(dc) if dc.bitmap == hbm && !dc.info_dc).then_some(h)
    }) else {
        return false;
    };
    // Aliased HBITMAPs may not independently overwrite one another's work.
    let start = s.dx.address();
    if overlaps_active(&objects, start, bm.byte_len)
        || objects.values().any(|o| {
            matches!(o, Obj::Bitmap(other)
            if other.backing.external_bits && other.overlaps(start as *const u8, bm.byte_len))
        })
    {
        return false;
    }
    // The staging view is exactly byte_len bytes, serialized by objs().
    if !unsafe { s.dx.transfer(&s.pixels, bm.byte_len, false) } {
        return false;
    }
    s.epoch.fetch_add(1, Ordering::Release);
    let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) else {
        unreachable!()
    };
    dc.meta_rgn = None;
    dc.replace_clip(None);
    true
}

pub(crate) fn end_dx_rendering(hbm: usize) -> bool {
    let objects = objs().lock().unwrap();
    let Some(Obj::Bitmap(bm)) = objects.get(&hbm) else {
        return false;
    };
    let Some(s) = surface(bm) else { return false };
    if epoch(bm) & 1 == 0 {
        return false;
    }
    s.epoch.fetch_add(1, Ordering::Release);
    objects
        .values()
        .any(|o| matches!(o, Obj::Dc(dc) if dc.bitmap == hbm && !dc.info_dc))
        && unsafe { s.dx.transfer(&s.pixels, bm.byte_len, true) }
}
