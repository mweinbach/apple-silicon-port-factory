//! GDI print jobs for the virtual spooler. Record formats and print state
//! adapted from Wine 12.0-rc2 dlls/gdi32/{dc,emfdc}.c, copyright 1993,
//! 1994, 2016 Alexandre Julliard, 1997 Bertho A. Stultiens, 1999 Huw D M
//! Davies, 2021 Jacek Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The virtual queue stores NT EMF 1.003 records in guest spool state.
//! Never forward a guest driver escape or print job to a host printer.
//! ABORTPROC runs outside the GDI and spool locks and can reenter GDI.

use super::*;
use crate::misc::winspool_drv::{self as spool, devmode::DEVMODEW, state::PRINTER_DEFAULTSW};
use std::sync::atomic::AtomicBool;

mod spool_file;
pub use spool_file::{GdiDeleteSpoolFileHandle, GdiGetDevmodeForPage, GdiGetSpoolFileHandle};

mod escape;
pub use escape::{DrawEscape, Escape, ExtEscape, NamedEscape};

const SP_ERROR: i32 = -1;
const ERROR_OPERATION_ABORTED: u32 = 995;
const EMRI_METAFILE_DATA: u32 = 12;
const EMRI_DEVMODE: u32 = 3;
const EMRI_METAFILE_EXT: u32 = 13;

fn failed(code: u32) -> i32 {
    crate::teb::set_last_error(code);
    SP_ERROR
}

#[derive(Debug)]
pub(super) struct Job {
    handle: usize,
    live: AtomicBool,
    page: AtomicBool,
    changed_mode: AtomicBool,
    band: AtomicBool,
}

impl Drop for Job {
    fn drop(&mut self) {
        let error = crate::teb::last_error();
        unsafe {
            if self.live.load(Ordering::Acquire) {
                spool::AbortPrinter(self.handle as HANDLE);
            }
            spool::ClosePrinter(self.handle as HANDLE);
        }
        crate::teb::set_last_error(error);
    }
}

fn append(bytes: &mut Vec<u8>, words: &[u32]) {
    for n in words {
        bytes.extend_from_slice(&n.to_le_bytes());
    }
}

impl Job {
    unsafe fn begin(
        mut name: Vec<u16>,
        mut mode: DEVMODEW,
        mut title: Vec<u16>,
    ) -> Option<(Self, i32)> {
        let mut printer = std::ptr::null_mut();
        let mut datatype = crate::strings::to_wide_z("NT EMF 1.003");
        let mut defaults = PRINTER_DEFAULTSW {
            pDatatype: datatype.as_mut_ptr(),
            pDevMode: &mut mode,
            DesiredAccess: 8, // PRINTER_ACCESS_USE
        };
        if spool::OpenPrinterW(name.as_mut_ptr(), &mut printer, &mut defaults) == FALSE {
            return None;
        }
        let job = Self {
            handle: printer as usize,
            live: AtomicBool::new(false),
            page: AtomicBool::new(false),
            changed_mode: AtomicBool::new(false),
            band: AtomicBool::new(false),
        };
        let doc = if title.is_empty() {
            std::ptr::null_mut()
        } else {
            title.as_mut_ptr()
        };
        let mut info = [doc, std::ptr::null_mut(), datatype.as_mut_ptr()];
        let id = spool::StartDocPrinterW(printer, 1, info.as_mut_ptr().cast());
        if id == 0 {
            return None;
        }
        job.live.store(true, Ordering::Release);
        let mut data = Vec::with_capacity(16 + title.len() * 2);
        let offset = if title.is_empty() { 0 } else { 16 };
        append(
            &mut data,
            &[0x10000, 16 + title.len() as u32 * 2, offset, 0],
        );
        for unit in title {
            data.extend(unit.to_le_bytes());
        }
        if !job.write(&data) {
            return None;
        }
        Some((job, id as i32))
    }

    fn write(&self, bytes: &[u8]) -> bool {
        let mut sent = 0;
        unsafe {
            spool::WritePrinter(
                self.handle as HANDLE,
                bytes.as_ptr().cast_mut().cast(),
                bytes.len() as u32,
                &mut sent,
            ) != FALSE
                && sent as usize == bytes.len()
        }
    }

    pub(super) fn in_page(&self) -> bool {
        self.page.load(Ordering::Acquire)
    }

    pub(super) fn start_page(&self, explicit: bool) -> bool {
        if self.in_page() {
            return !explicit;
        }
        if !self.live.load(Ordering::Acquire)
            || unsafe { spool::StartPagePrinter(self.handle as HANDLE) } == FALSE
        {
            return false;
        }
        self.page.store(true, Ordering::Release);
        true
    }

    unsafe fn finish_page(&self, mode: &DEVMODEW, bytes: &[u8]) -> bool {
        let write_mode = self.changed_mode.swap(false, Ordering::AcqRel);
        let mut header = Vec::new();
        append(&mut header, &[EMRI_METAFILE_DATA, bytes.len() as u32]);
        if !self.write(&header) || !self.write(bytes) {
            return false;
        }
        let mut size = (8 + bytes.len()) as u64;
        if write_mode {
            // DEVMODEW has no padding. Virtual queues own no driver-private bytes.
            let fields = std::slice::from_raw_parts(
                (mode as *const DEVMODEW).cast::<u8>(),
                std::mem::size_of::<DEVMODEW>(),
            );
            let Some(payload) = fields.get(..mode.dmSize as usize) else {
                return false;
            };
            if mode.dmDriverExtra != 0 {
                return false;
            }
            header.clear();
            append(&mut header, &[EMRI_DEVMODE, payload.len() as u32]);
            if !self.write(&header) || !self.write(payload) {
                return false;
            }
            size += 8 + payload.len() as u64;
        }
        header.clear();
        append(&mut header, &[EMRI_METAFILE_EXT, 8]);
        header.extend_from_slice(&size.to_le_bytes());
        if !self.write(&header) || spool::EndPagePrinter(self.handle as HANDLE) == FALSE {
            return false;
        }
        self.band.store(false, Ordering::Release);
        self.page.store(false, Ordering::Release);
        true
    }

    unsafe fn terminate(&self, abort: bool) -> bool {
        let h = self.handle as HANDLE;
        let ok = if abort {
            spool::AbortPrinter(h)
        } else {
            spool::EndDocPrinter(h)
        };
        if ok == FALSE {
            return false;
        }
        self.live.store(false, Ordering::Release);
        true
    }
}

pub(super) fn current(dc: &DcData) -> Option<&Arc<Job>> {
    dc.meta.as_ref()?.job.as_ref()
}

fn page(objects: &HashMap<usize, Obj>, dc: &DcData, job: Arc<Job>) -> Option<Arc<emf::Recorder>> {
    let rec = emf::Recorder::page(dc, job);
    for handle in [dc.pen, dc.brush, dc.font] {
        if !rec.select(objects, handle) {
            return None;
        }
    }
    let p = dc.current_pos;
    if (p.x != 0 || p.y != 0) && !rec.attr(27, &[p.x as u32, p.y as u32]) {
        return None;
    }
    for (kind, value, default) in [
        (25, dc.bk_color, 0xffffff),
        (18, dc.bk_mode as u32, 2),
        (17, dc.map_mode as u32, 1),
        (19, dc.poly_fill as u32, 1),
        (20, dc.rop2 as u32, 13),
        (21, dc.stretch_blt_mode as u32, 1),
        (22, dc.text_align, 0),
        (24, dc.text_color, 0),
        (57, dc.arc_direction as u32, 1),
    ] {
        if value != default && !rec.attr(kind, &[value]) {
            return None;
        }
    }
    for (kind, (x, y), default) in [
        (10, dc.wnd_org, 0),
        (12, dc.vport_org, 0),
        (9, dc.wnd_ext, 1),
        (11, dc.vport_ext, 1),
    ] {
        if (x != default || y != default) && !rec.attr(kind, &[x as u32, y as u32]) {
            return None;
        }
    }
    let x = dc.world_xform;
    if !x.is_identity()
        && !rec.attr(
            35,
            &[x.eM11, x.eM12, x.eM21, x.eM22, x.eDx, x.eDy].map(f32::to_bits),
        )
    {
        return None;
    }
    Some(Arc::new(rec))
}

pub(super) fn reset_mode(dc: &mut DcData) {
    if let Some(job) = current(dc).cloned() {
        job.changed_mode.store(true, Ordering::Release);
        // ResetDC restores the stock selection and initial logical state.
        dc.meta = page(&HashMap::new(), dc, job);
    }
}

unsafe fn doc_name(info: *const u8, ansi: bool) -> Result<Vec<u16>, u32> {
    if info.is_null() {
        return Ok(Vec::new());
    }
    if !guest_buffer(info, 4, false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let size = info.cast::<u32>().read_unaligned() as usize;
    if size < 24 || !guest_buffer(info, size.min(40), false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let read = |at: usize| -> Result<Vec<u16>, u32> {
        if size < at + 8 {
            return Ok(Vec::new());
        }
        let p = info.add(at).cast::<*const u8>().read_unaligned();
        if p.is_null() {
            return Ok(Vec::new());
        }
        wmf::terminated_wide(p, ansi, 1).ok_or(ERROR_INVALID_PARAMETER)
    };
    let title = read(8)?;
    if read(16)?.len() > 1 {
        log::warn!("StartDoc: file output is not a virtual spool queue");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let _datatype = read(24)?; // StartDoc uses NT EMF 1.003 for a GDI spool job.
    Ok(title)
}

unsafe fn start(hdc: usize, info: *const u8, ansi: bool) -> i32 {
    let title = match doc_name(info, ansi) {
        Ok(name) => name,
        Err(e) => return failed(e),
    };
    let pending = Arc::new(AtomicBool::new(false));
    let callback = {
        let mut objects = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) else {
            return failed(ERROR_INVALID_HANDLE);
        };
        if dc.starting.strong_count() != 0 || current(dc).is_some() {
            return SP_ERROR;
        }
        dc.starting = Arc::downgrade(&pending);
        dc.abort_proc
    };
    if callback != 0 {
        if !wmf::valid_callback(callback) {
            return failed(ERROR_INVALID_PARAMETER);
        }
        if crate::call_guest8(callback, hdc as u64, 0, 0, 0, 0, 0, 0, 0) as i32 == FALSE {
            let mut objects = objs().lock().unwrap();
            if let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) {
                dc.print_aborted = true;
            }
            return 0;
        }
    }
    let mut objects = objs().lock().unwrap();
    if !matches!(objects.get(&hdc), Some(Obj::Dc(_))) {
        return failed(ERROR_INVALID_HANDLE);
    }
    if pending.load(Ordering::Acquire) {
        if let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) {
            dc.print_aborted = true;
        }
        return failed(ERROR_OPERATION_ABORTED);
    }
    let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
        unreachable!()
    };
    if dc.info_dc {
        return failed(err::ERROR_NOT_SUPPORTED);
    }
    let (Some(queue), Some(printer)) = (&dc.print_queue, &dc.printer) else {
        return failed(err::ERROR_NOT_SUPPORTED);
    };
    if dc.meta.is_some() {
        return SP_ERROR;
    }
    let Some((job, id)) = Job::begin(queue.as_ref().clone(), printer.current, title) else {
        return SP_ERROR;
    };
    let Some(rec) = page(&objects, dc, Arc::new(job)) else {
        return SP_ERROR;
    };
    let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) else {
        unreachable!()
    };
    dc.print_aborted = false;
    dc.meta = Some(rec);
    id
}

pub unsafe extern "win64" fn StartDocW(hdc: usize, info: *const u8) -> i32 {
    start(hdc, info, false)
}
pub unsafe extern "win64" fn StartDocA(hdc: usize, info: *const u8) -> i32 {
    start(hdc, info, true)
}

pub unsafe extern "win64" fn SetAbortProc(hdc: usize, callback: usize) -> i32 {
    change_device_attr(hdc, FALSE, |dc| {
        dc.abort_proc = callback;
        TRUE
    })
}

pub(crate) unsafe fn do_banding(hdc: usize, start: bool) -> Option<(i32, i32, i32, i32)> {
    let state = {
        let objects = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return None;
        };
        if dc.info_dc || dc.printer.is_none() {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return None;
        }
        let Some(job) = current(dc) else {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return None;
        };
        if start {
            if !job.start_page(false) {
                return None;
            }
            job.band.store(true, Ordering::Release);
            let (w, h, _, _) = dc.device_metrics();
            Some((0, 0, w, h))
        } else {
            if !job.band.swap(false, Ordering::AcqRel) {
                return None;
            }
            None
        }
    };
    if let Some(band) = state {
        Some(band)
    } else if EndPage(hdc) > 0 {
        Some((-1, -1, 0, 0))
    } else {
        None
    }
}

pub(crate) fn per_band_info(hdc: usize) -> Option<(i32, i32)> {
    let objects = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return None;
    };
    if dc.printer.is_none() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return None;
    }
    let (w, h, _, _) = dc.device_metrics();
    Some((w, h))
}

pub unsafe extern "win64" fn GdiIsMetaPrintDC(hdc: usize) -> BOOL {
    matches!(objs().lock().unwrap().get(&hdc),Some(Obj::Dc(dc)) if current(dc).is_some()) as BOOL
}

pub unsafe extern "win64" fn StartPage(hdc: usize) -> i32 {
    change_device_attr(hdc, SP_ERROR, |dc| {
        if current(dc).is_some_and(|job| job.start_page(true)) {
            1
        } else {
            SP_ERROR
        }
    })
}

unsafe fn finish(hdc: usize, document: bool, abort: bool) -> i32 {
    let mut objects = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
        return failed(ERROR_INVALID_HANDLE);
    };
    let Some(job) = current(dc).cloned() else {
        return SP_ERROR;
    };
    let mut ok = true;
    if !abort && job.in_page() {
        let recorder = dc.meta.as_ref().unwrap();
        ok = match recorder.finish() {
            Ok(bytes) => job.finish_page(&dc.printer.as_ref().unwrap().current, &bytes),
            Err(e) => {
                failed(e);
                false
            }
        };
    } else if !document {
        return SP_ERROR;
    }
    let next = if ok && !document {
        let next = page(&objects, dc, job.clone());
        ok = next.is_some();
        next
    } else {
        None
    };
    if document && ok {
        ok = job.terminate(abort);
    }
    let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) else {
        unreachable!()
    };
    dc.meta = next;
    if document && ok {
        dc.print_aborted = abort;
    }
    drop(objects);
    drop(job);
    if ok {
        1
    } else {
        SP_ERROR
    }
}

pub unsafe extern "win64" fn EndPage(hdc: usize) -> i32 {
    finish(hdc, false, false)
}
pub unsafe extern "win64" fn EndDoc(hdc: usize) -> i32 {
    finish(hdc, true, false)
}
pub unsafe extern "win64" fn AbortDoc(hdc: usize) -> i32 {
    finish(hdc, true, true)
}

/// Queries whether the virtual printer DC `hdc` has an aborted print job,
/// invoking any registered `SetAbortProc` callback outside the GDI object
/// lock. Returns `None` if `hdc` is not a live virtual printer DC.
pub(crate) unsafe fn check_print_abort(hdc: usize) -> Option<bool> {
    let callback = {
        let objects = objs().lock().unwrap();
        let Obj::Dc(dc) = objects.get(&hdc)? else {
            return None;
        };
        if dc.printer.is_none() {
            return None;
        }
        if dc.print_aborted {
            return Some(true);
        }
        let Some(job) = current(dc) else {
            return Some(false);
        };
        if !job.live.load(Ordering::Acquire) {
            return Some(true);
        }
        dc.abort_proc
    };
    if callback == 0 || !wmf::valid_callback(callback) {
        return Some(false);
    }
    if crate::call_guest8(callback, hdc as u64, 0, 0, 0, 0, 0, 0, 0) as i32 == FALSE {
        let mut objects = objs().lock().unwrap();
        if let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) {
            dc.print_aborted = true;
        }
        return Some(true);
    }
    Some(false)
}

/// Signal the active operation. A cancelled playback or StartDoc observes
/// the cancellation on return from an unlocked callback. Future operations
/// have distinct lifetime tokens. This must not abort a whole print job.
pub unsafe extern "win64" fn CancelDC(hdc: usize) -> BOOL {
    change_device_attr(hdc, FALSE, |dc| {
        let mut signalled = false;
        for active in [&dc.playing, &dc.starting] {
            if let Some(token) = active.upgrade() {
                token.store(true, Ordering::Release);
                signalled = true;
            }
        }
        if !signalled {
            crate::teb::set_last_error(err::ERROR_NOT_FOUND);
        }
        signalled as BOOL
    })
}

/// The virtual spooler owns the queues for this process. The service
/// itself is initialized lazily on the first request.
pub unsafe extern "win64" fn GdiInitSpool() -> u32 {
    let state = spool::state::spooler()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if state.drivers.is_empty() {
        crate::teb::set_last_error(spool::state::ERROR_UNKNOWN_PRINTER_DRIVER);
        return 0;
    }
    1
}

/// Wine 12.0-rc2 dlls/win32u/printdrv.c, copyright John Harvey (1996),
/// Huw Davies and Andreas Mohr (1998), Klaas van Gend (1999). The Win32
/// spool service protocol has no kernel message source on this backend.
/// Keep the documented polling behavior of the Wine provider, including
/// leaving both opaque buffers untouched on timeout.
pub unsafe extern "win64" fn GdiGetSpoolMessage(
    _first: *mut u8,
    _first_size: u32,
    _second: *mut u8,
    _second_size: u32,
) -> u32 {
    log::debug!("GdiGetSpoolMessage: no kernel spool service queue");
    std::thread::sleep(std::time::Duration::from_millis(500));
    0
}

#[cfg(test)]
mod tests {
    use crate::misc::gdi32::*;
    use crate::misc::winspool_drv::state::{spooler, DEFAULT_PRINTER_NAME};
    use std::ptr::{null, null_mut};

    unsafe fn dc() -> usize {
        let device = crate::strings::to_wide_z(DEFAULT_PRINTER_NAME);
        let dc = CreateDCW(null(), device.as_ptr(), null(), null());
        assert_ne!(dc, 0);
        dc
    }

    fn dword(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn two_real_emf_pages_and_mode_change_reach_the_virtual_queue() {
        unsafe {
            let dc = dc();
            assert_eq!(GdiIsMetaPrintDC(dc), 0);
            assert_eq!(StartPage(dc), -1);
            let mut unaligned = [0u8; 41];
            let info = unaligned.as_mut_ptr().add(1);
            let title = b"Record test\0";
            info.cast::<[usize; 5]>()
                .write_unaligned([40, title.as_ptr() as usize, 0, 0, 0]);
            let id = StartDocA(dc, info);
            assert!(id > 0);
            assert_eq!(GetObjectType(dc), 3);
            assert_eq!(GdiIsMetaPrintDC(dc), 1);
            assert_eq!(StartDocW(dc, null()), -1);
            assert_eq!(EndPage(dc), -1);
            assert_eq!(StartPage(dc), 1);
            assert_eq!(StartPage(dc), -1);
            assert_eq!(ResetDCW(dc, null()), 0);
            assert_eq!(Rectangle(dc, 1, 2, 3, 4), 1);
            assert_eq!(EndPage(dc), 1);
            use crate::misc::winspool_drv::devmode::{default_devmode_w, DEVMODEW};
            let mode = default_devmode_w(DEFAULT_PRINTER_NAME);
            let mut next = mode;
            next.dmOrientation = 2;
            assert_eq!(ResetDCW(dc, (&next as *const DEVMODEW).cast()), dc);
            assert_eq!(SetPixel(dc, 4, 6, 0x112233), 0x112233);
            assert_eq!(EndDoc(dc), 1);
            assert_eq!(GdiIsMetaPrintDC(dc), 0);
            assert_eq!(EndDoc(dc), -1);
            assert_eq!(DeleteDC(dc), 1);
            let name = crate::strings::to_wide_z(DEFAULT_PRINTER_NAME);
            let spec = crate::strings::to_wide_z(&format!("{DEFAULT_PRINTER_NAME},Job {id}"));
            let file = GdiGetSpoolFileHandle(
                name.as_ptr(),
                (&mode as *const DEVMODEW).cast(),
                spec.as_ptr(),
            );
            assert!(!file.is_null());
            let mut cur = null_mut();
            let mut prev = null_mut();
            assert_eq!(GdiGetDevmodeForPage(file, 1, &mut cur, &mut prev), 1);
            assert_eq!(cur, prev);
            let initial = cur;
            assert_ne!(cur as usize, &mode as *const DEVMODEW as usize);
            assert_eq!(cur.cast::<DEVMODEW>().read_unaligned().dmOrientation, 1);
            assert_eq!(GdiGetDevmodeForPage(file, 2, &mut cur, &mut prev), 1);
            assert_eq!(prev, initial);
            assert_ne!(cur, prev);
            assert_eq!(cur.cast::<DEVMODEW>().read_unaligned().dmOrientation, 2);
            let second = cur;
            assert_eq!(GdiGetDevmodeForPage(file, 3, &mut cur, &mut prev), 0);
            assert_eq!((cur, prev), (second, initial));
            assert_eq!(GdiGetDevmodeForPage(file, 1, &mut cur, null_mut()), 1);
            assert_eq!(cur, initial);
            assert_eq!(GdiDeleteSpoolFileHandle(file), 1);
            assert_eq!(GdiDeleteSpoolFileHandle(file), 0);
            assert_eq!(GdiGetDevmodeForPage(file, 0, null_mut(), null_mut()), 0);
            let job = {
                let mut state = spooler().lock().unwrap();
                let n = state.jobs.iter().position(|j| j.id == id as u32).unwrap();
                state.jobs.remove(n)
            };
            assert!(job.ended);
            assert_eq!((job.total_pages, job.pages_printed), (2, 2));
            assert_eq!(job.datatype, "NT EMF 1.003");
            assert_eq!(job.document, "Record test");
            assert!(job.output_file.is_none());
            let bytes = job.data;
            assert_eq!(dword(&bytes, 0), 0x10000);
            let mut at = dword(&bytes, 4) as usize;
            for page in 0..2 {
                let start = at;
                assert_eq!(dword(&bytes, at), 12);
                let n = dword(&bytes, at + 4) as usize;
                at += 8;
                assert_eq!(validated_emf_len(&bytes[at..at + n]), Ok(n));
                at += n;
                if page == 1 {
                    assert_eq!(dword(&bytes, at), 3);
                    assert_eq!(dword(&bytes, at + 4), 220);
                    at += 228;
                }
                assert_eq!(dword(&bytes, at), 13);
                assert_eq!(dword(&bytes, at + 4), 8);
                assert_eq!(dword(&bytes, at + 8) as usize, at - start);
                at += 16;
            }
            assert_eq!(at, bytes.len());
        }
    }

    #[test]
    fn abort_and_delete_release_jobs_and_preserve_invalid_outputs() {
        unsafe {
            let dc = dc();
            let mut out = [0x55u8; 16];
            let p = out.as_mut_ptr().add(1);
            assert_eq!(ExtEscape(dc, 42, 0, null(), 7, p), 0);
            assert_eq!(out, [0x55; 16]);
            assert_eq!(
                Escape(dc, 8, 2, (&12u16 as *const u16).cast(), null_mut()),
                1
            );
            assert_eq!(Escape(dc, 12, 0, null(), p), 1);
            assert_eq!(p.cast::<i32>().read_unaligned(), GetDeviceCaps(dc, 110));
            assert_eq!(out[0], 0x55);
            assert_eq!(out[9], 0x55);
            for delete in [false, true] {
                let id = StartDocW(dc, null());
                assert!(id > 0);
                assert_eq!(
                    ExtEscape(dc, 19, 5, b"\x03\0XYZ".as_ptr(), 0, null_mut()),
                    3
                );
                if delete {
                    assert_eq!(DeleteDC(dc), 1);
                } else {
                    assert_eq!(AbortDoc(dc), 1);
                }
                assert!(!spooler()
                    .lock()
                    .unwrap()
                    .jobs
                    .iter()
                    .any(|j| j.id == id as u32));
            }
            assert_eq!(AbortDoc(dc), -1);
            assert_eq!(SetAbortProc(dc, 0), 0);
            assert_eq!(CancelDC(dc), 0);
        }
    }
}
