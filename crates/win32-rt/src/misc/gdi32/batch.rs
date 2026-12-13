// Thread-local limits and flush boundaries follow Microsoft Learn
// GdiFlush, GdiGetBatchLimit and GdiSetBatchLimit. ABI from Wine
// 12.0-rc2 include/wingdi.h and dlls/gdi32/gdi32.spec.
//
// The default is synchronous. Opted-in SetPixelV calls on owned 32-bit
// DDBs can share a batch. No guest pointers or externally visible storage
// can enter it. All ordinary object-table access drains the batch before
// observing or mutating any selected object, even from another thread.
use super::*;
use std::cell::Cell;
use std::sync::{atomic::AtomicBool, LockResult, MutexGuard};
use std::thread::ThreadId;

const DEFAULT_LIMIT: u32 = 1;
const BUFFER_CAPACITY: usize = 256;

struct Pixel {
    bitmap: usize,
    x: i32,
    y: i32,
    value: [u8; 4],
}

#[derive(Default)]
struct Pending {
    owner: Option<ThreadId>,
    pixels: Vec<Pixel>,
}

#[derive(Default)]
struct Storage {
    entries: HashMap<usize, Obj>,
    shared: std::collections::HashSet<usize>,
    backings: std::collections::HashSet<usize>,
    peak: u32,
}

pub(super) struct Access<'a> {
    storage: MutexGuard<'a, Storage>,
}

impl std::ops::Deref for Access<'_> {
    type Target = HashMap<usize, Obj>;
    fn deref(&self) -> &Self::Target {
        &self.storage.entries
    }
}

impl std::ops::DerefMut for Access<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.storage.entries
    }
}

impl Access<'_> {
    fn current(&self) -> u32 {
        // Stock handles never enter this table. A USER window owns its
        // client and outer DCs but their backing images are private.
        self.len()
            .saturating_sub(self.storage.shared.len())
            .saturating_sub(self.storage.backings.len())
            .min(u32::MAX as usize) as u32
    }

    pub(super) fn insert_backing(&mut self, h: usize, bitmap: BitmapData) -> Option<Obj> {
        self.storage.backings.insert(h);
        self.storage.entries.insert(h, Obj::Bitmap(bitmap))
    }

    pub(super) fn remove(&mut self, h: &usize) -> Option<Obj> {
        self.storage.shared.remove(h);
        self.storage.backings.remove(h);
        self.storage.entries.remove(h)
    }

    pub(super) fn mark_system(&mut self, h: usize, shared: bool) {
        if shared
            && !self.storage.backings.contains(&h)
            && matches!(
                self.get(&h),
                Some(Obj::Brush(_) | Obj::Pen(_) | Obj::Bitmap(_))
            )
        {
            self.storage.shared.insert(h);
        } else {
            self.storage.shared.remove(&h);
        }
    }

    pub(super) fn is_system(&self, h: usize) -> bool {
        self.storage.shared.contains(&h)
    }
}

impl Drop for Access<'_> {
    fn drop(&mut self) {
        // Publish high water under the same mutex as the table mutation.
        // No object scan or second global lock for ordinary drawing.
        if self.len() > self.storage.peak as usize {
            self.storage.peak = self.storage.peak.max(self.current());
        }
    }
}

pub(crate) fn gui_resource_counts() -> (u32, u32) {
    let table = objs().lock().unwrap_or_else(|e| e.into_inner());
    let count = table.current();
    (count, table.storage.peak.max(count))
}

#[derive(Default)]
pub(super) struct Objects {
    table: Mutex<Storage>,
    // Always take table first. The flag avoids touching the second
    // mutex for the default synchronous path.
    pending: AtomicBool,
    queue: Mutex<Pending>,
}

static OBJECTS: OnceLock<Objects> = OnceLock::new();

pub(super) fn objs() -> &'static Objects {
    OBJECTS.get_or_init(Objects::default)
}

impl Objects {
    pub(super) fn lock(&self) -> LockResult<Access<'_>> {
        let (storage, poisoned) = match self.table.lock() {
            Ok(inner) => (inner, false),
            Err(e) => (e.into_inner(), true),
        };
        self.flush_locked(&storage.entries, None);
        let guard = Access { storage };
        if poisoned {
            Err(std::sync::PoisonError::new(guard))
        } else {
            Ok(guard)
        }
    }

    // The object lock serializes the flag, queue ownership and all DDB
    // accesses. Only an explicit GdiFlush reports execution errors.
    fn flush_locked(&self, table: &HashMap<usize, Obj>, only: Option<ThreadId>) -> bool {
        if !self.pending.load(Ordering::Relaxed) {
            return true;
        }
        let mut batch = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if only.is_some() && only != batch.owner {
            return true;
        }
        self.submit(table, &mut batch)
    }

    fn submit(&self, table: &HashMap<usize, Obj>, batch: &mut Pending) -> bool {
        let mut success = true;
        for pixel in batch.pixels.drain(..) {
            let Some(Obj::Bitmap(bm)) = table.get(&pixel.bitmap) else {
                success = false;
                continue;
            };
            if !eligible(bm) || !bm.valid_pixels(true) {
                success = false;
                continue;
            }
            // All pixel bytes are GDI owned, with no callback or guest
            // memory lookup possible during teardown.
            success &= unsafe { bm.set_rgba(pixel.x, pixel.y, pixel.value) };
        }
        batch.owner = None;
        self.pending.store(false, Ordering::Relaxed);
        success
    }
}

struct ThreadState {
    owner: ThreadId,
    limit: Cell<u32>,
}

impl Drop for ThreadState {
    fn drop(&mut self) {
        let Some(objects) = OBJECTS.get() else {
            return;
        };
        if !objects.pending.load(Ordering::Relaxed) {
            return;
        }
        // Never block on a possibly exiting peer. If the lock is in use,
        // the next observer still drains this queue before touching a DDB.
        if let Ok(table) = objects.table.try_lock() {
            objects.flush_locked(&table.entries, Some(self.owner));
        }
    }
}

thread_local! {
    static THREAD: ThreadState = ThreadState {
        owner: std::thread::current().id(),
        limit: Cell::new(DEFAULT_LIMIT),
    };
}

fn eligible(bm: &BitmapData) -> bool {
    bm.bpp == 32
        && !bm.is_dib
        && !bm.backing.external_bits
        && bm.backing.external_owner.is_none()
        && bm.masks.is_none()
}

pub(super) fn enqueue(hdc: usize, x: i32, y: i32, color: u32) -> bool {
    let Ok((owner, limit)) = THREAD.try_with(|state| (state.owner, state.limit.get())) else {
        return false;
    };
    if limit <= 1 {
        return false;
    }
    let objects = objs();
    let Ok(table) = objects.table.lock() else {
        return false;
    };
    let table = &table.entries;
    let Some(Obj::Dc(dc)) = table.get(&hdc) else {
        return false;
    };
    if dc.window != 0
        || hdc == WINDOW_DC_BASE
        || dc.printer.is_some()
        || dc.display_source.is_some()
    {
        return false;
    }
    let Some(Obj::Bitmap(bm)) = table.get(&dc.bitmap) else {
        return false;
    };
    if !eligible(bm) || !bm.valid_pixels(true) {
        return false;
    }
    let POINT { x, y } = dc.device_point(POINT { x, y });
    if x as usize >= bm.width || y as usize >= bm.height || !dc.accepts(x, y) {
        return false;
    }
    let value = colorref_to_rgba(dc.resolve_color(table, color));
    let mut batch = objects.queue.lock().unwrap_or_else(|e| e.into_inner());
    if batch.owner.is_some_and(|previous| previous != owner) {
        objects.submit(table, &mut batch);
    }
    if batch.pixels.try_reserve(1).is_err() {
        return false;
    }
    batch.owner = Some(owner);
    batch.pixels.push(Pixel {
        bitmap: dc.bitmap,
        x,
        y,
        value,
    });
    dc.bounds.point(x, y);
    objects.pending.store(true, Ordering::Relaxed);
    if batch.pixels.len() >= (limit as usize).min(BUFFER_CAPACITY) {
        objects.submit(table, &mut batch);
    }
    true
}

pub unsafe extern "win64" fn GdiFlush() -> BOOL {
    let objects = objs();
    let Ok(table) = objects.table.lock() else {
        return FALSE;
    };
    objects.flush_locked(&table.entries, Some(std::thread::current().id())) as BOOL
}

pub(super) fn barrier() {
    if let Some(objects) = OBJECTS.get().filter(|o| o.pending.load(Ordering::Relaxed)) {
        if let Ok(table) = objects.table.lock() {
            objects.flush_locked(&table.entries, None);
        }
    }
}

pub unsafe extern "win64" fn GdiGetBatchLimit() -> u32 {
    barrier();
    THREAD.try_with(|state| state.limit.get()).unwrap_or(0)
}

pub unsafe extern "win64" fn GdiSetBatchLimit(limit: u32) -> u32 {
    barrier();
    let limit = if limit == 0 { DEFAULT_LIMIT } else { limit };
    THREAD
        .try_with(|state| state.limit.replace(limit))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending() -> usize {
        let objects = objs();
        let _table = objects.table.lock().unwrap();
        let count = objects.queue.lock().unwrap().pixels.len();
        count
    }

    #[test]
    fn counts_track_public_handles_exclude_hidden_backings_and_retain_peaks() {
        unsafe {
            let (before, peak) = gui_resource_counts();
            let dc = CreateCompatibleDC(0);
            let brush = CreateSolidBrush(0x123456);
            let bitmap = CreateCompatibleBitmap(dc, 4, 3);
            assert_eq!(gui_resource_counts().0, before + 3);
            assert!(gui_resource_counts().1 >= peak.max(before + 3));
            let prior = SelectObject(dc, bitmap);
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(gui_resource_counts().0, before + 3);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(SelectObject(dc, prior), bitmap);
            set_system_object(brush, true);
            set_system_object(brush, true);
            assert_eq!(gui_resource_counts().0, before + 2);
            assert_eq!(DeleteObject(brush), TRUE);
            set_system_object(brush, false);
            assert_eq!(gui_resource_counts().0, before + 3);
            let hwnd = 0x00fdfd30;
            let win = window_dc(hwnd);
            assert!(ensure_window_bitmap(win, 3, 4));
            assert!(ensure_window_bitmap(win, 5, 6));
            assert_eq!(gui_resource_counts().0, before + 4);
            let client = GdiRect {
                left: 1,
                top: 2,
                right: 6,
                bottom: 8,
            };
            let outer = window_outer_dc(hwnd, 7, 9, client);
            assert_ne!(outer, 0);
            assert_eq!(gui_resource_counts().0, before + 5);
            forget_window_dc(hwnd);
            assert_eq!(gui_resource_counts().0, before + 3);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
            let (after, record) = gui_resource_counts();
            assert_eq!(after, before);
            assert!(record >= peak.max(before + 5));
        }
    }

    #[test]
    fn opt_in_batches_flush_on_limit_explicit_reads_and_selection() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 4, 1);
            let old = SelectObject(dc, bitmap);
            assert_eq!(GdiGetBatchLimit(), 1);
            assert_eq!(GdiSetBatchLimit(2), 1);
            assert_eq!(SetPixelV(dc, 0, 0, 0x405060), TRUE);
            assert_eq!(pending(), 1);
            assert_eq!(GdiFlush(), TRUE);
            assert_eq!(pending(), 0);
            assert_eq!(GetPixel(dc, 0, 0), 0x405060);
            assert_eq!(SetPixelV(dc, 1, 0, 0x654321), TRUE);
            assert_eq!(SetPixelV(dc, 1, 0, 0x123456), TRUE);
            assert_eq!(pending(), 0);
            assert_eq!(GetPixel(dc, 1, 0), 0x123456);
            assert_eq!(SetPixelV(dc, 2, 0, 0x777777), TRUE);
            assert_eq!(GetPixel(dc, 2, 0), 0x777777);
            assert_eq!(pending(), 0);
            assert_eq!(SetPixelV(dc, 3, 0, 0x443322), TRUE);
            assert_eq!(SelectObject(dc, old), bitmap);
            assert_eq!(pending(), 0);
            assert_eq!(SelectObject(dc, bitmap), old);
            assert_eq!(GetPixel(dc, 3, 0), 0x443322);
            assert_eq!(SetPixelV(dc, 4, 0, 0x123456), FALSE);
            assert_eq!(GdiSetBatchLimit(0), 2);
            assert_eq!(GdiGetBatchLimit(), 1);
            assert_eq!(SelectObject(dc, old), bitmap);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn dib_sections_are_synchronous_even_at_high_batch_limits() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut info = [0u32; 10];
            info[..4].copy_from_slice(&[40, 1, 1, 0x0020_0001]);
            let mut ptr = std::ptr::null_mut();
            let bm = CreateDIBSection(
                dc,
                info.as_ptr().cast(),
                0,
                &mut ptr,
                std::ptr::null_mut(),
                0,
            );
            let old = SelectObject(dc, bm);
            assert!(!ptr.is_null());
            let previous = GdiSetBatchLimit(u32::MAX);
            assert_eq!(SetPixelV(dc, 0, 0, 0x112233), TRUE);
            assert_eq!(ptr.cast::<u32>().read_unaligned() & 0xffffff, 0x332211);
            assert_eq!(pending(), 0);
            assert_eq!(GdiSetBatchLimit(previous), u32::MAX);
            SelectObject(dc, old);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn peer_flush_is_local_but_peer_reads_observe_prior_pixels() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateBitmap(1, 1, 1, 32, std::ptr::null());
            let old = SelectObject(dc, bitmap);
            let previous = GdiSetBatchLimit(8);
            assert_eq!(SetPixelV(dc, 0, 0, 0x7abcde), TRUE);
            std::thread::spawn(move || {
                // A peer cannot explicitly flush the caller's pending batch.
                assert_eq!(GdiFlush(), TRUE);
                assert_eq!(pending(), 1);
                // But reads on the DDB have to serialize with prior writes.
                assert_eq!(GetPixel(dc, 0, 0), 0x7abcde);
                assert_eq!(pending(), 0);
                assert_eq!(SetPixel(dc, 0, 0, 0x543210), 0x543210);
            })
            .join()
            .unwrap();
            assert_eq!(GdiFlush(), TRUE);
            assert_eq!(GetPixel(dc, 0, 0), 0x543210);
            assert_eq!(GdiSetBatchLimit(previous), 8);
            assert_eq!(SelectObject(dc, old), bitmap);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn explicit_flush_reports_a_stale_entry_once_and_executes_later_writes() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateBitmap(1, 1, 1, 32, std::ptr::null());
            let old = SelectObject(dc, bitmap);
            let previous = GdiSetBatchLimit(8);
            assert_eq!(SetPixelV(dc, 0, 0, 1), TRUE);
            assert_eq!(SetPixelV(dc, 0, 0, 0x334455), TRUE);
            {
                // Guest object changes always cause an earlier barrier, so
                // inject a stale slot explicitly to exercise submit failure.
                let objects = objs();
                let _table = objects.table.lock().unwrap();
                let mut batch = objects.queue.lock().unwrap();
                batch.pixels[0].bitmap = 0;
            }
            assert_eq!(GdiFlush(), FALSE);
            assert_eq!(pending(), 0);
            assert_eq!(GdiFlush(), TRUE);
            assert_eq!(GetPixel(dc, 0, 0), 0x334455);
            assert_eq!(GdiSetBatchLimit(previous), 8);
            assert_eq!(SelectObject(dc, old), bitmap);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn limits_are_thread_local_and_exit_publishes_queued_pixels() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 2, 1);
            let old = SelectObject(dc, bitmap);
            let previous = GdiSetBatchLimit(3);
            std::thread::spawn(move || {
                assert_eq!(GdiGetBatchLimit(), 1);
                assert_eq!(GdiSetBatchLimit(8), 1);
                assert_eq!(SetPixelV(dc, 0, 0, 0x123456), TRUE);
                assert_eq!(pending(), 1);
            })
            .join()
            .unwrap();
            assert_eq!(pending(), 0);
            assert_eq!(GdiGetBatchLimit(), 3);
            assert_eq!(GetPixel(dc, 0, 0), 0x123456);
            assert_eq!(GdiSetBatchLimit(previous), 3);
            SelectObject(dc, old);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
