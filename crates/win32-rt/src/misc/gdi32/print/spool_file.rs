//! Print-processor spool cursor and page DEVMODE lifetimes, adapted
//! from Wine 12.0-rc2 dlls/gdi32/dc.c. Copyright 1993, 1994 Alexandre
//! Julliard, 1997 Bertho A. Stultiens, 1999 Huw D M Davies, 2021 Jacek
//! Caban for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use spool::state::{spooler, strip_local_server_prefix, OpenHandleKind};

struct Mode {
    last_page: u32,
    bytes: Box<[u8]>,
}

struct Source {
    printer: usize,
    position: i64,
    stopped: bool,
    allocated: usize,
    modes: Vec<Mode>,
}

impl Drop for Source {
    fn drop(&mut self) {
        let err = crate::teb::last_error();
        unsafe {
            spool::ClosePrinter(self.printer as HANDLE);
        }
        crate::teb::set_last_error(err);
    }
}

fn sources() -> &'static Mutex<HashMap<usize, Source>> {
    static SOURCES: OnceLock<Mutex<HashMap<usize, Source>>> = OnceLock::new();
    SOURCES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn mode_size(bytes: &[u8]) -> Option<usize> {
    let size = u16::from_le_bytes(bytes.get(68..70)?.try_into().ok()?) as usize;
    let extra = u16::from_le_bytes(bytes.get(70..72)?.try_into().ok()?) as usize;
    (72..=std::mem::size_of::<DEVMODEW>())
        .contains(&size)
        .then_some(size + extra)
}

unsafe fn open(printer: LPCWSTR, devmode: *const u8, name: LPCWSTR) -> Result<usize, u32> {
    use crate::user32::guest;
    if !guest::valid(devmode as usize, 72, false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let n = mode_size(std::slice::from_raw_parts(devmode, 72)).ok_or(ERROR_INVALID_PARAMETER)?;
    if !guest::valid(devmode as usize, n, false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let data = std::slice::from_raw_parts(devmode, n)
        .to_vec()
        .into_boxed_slice();
    let expected = if printer.is_null() {
        None
    } else {
        Some(guest::text(printer.cast(), false, 32768).ok_or(ERROR_INVALID_PARAMETER)?)
    };
    let mut doc = wmf::terminated_wide(name.cast(), false, 1).ok_or(ERROR_INVALID_PARAMETER)?;
    let mut handle = std::ptr::null_mut();
    if spool::OpenPrinterW(doc.as_mut_ptr(), &mut handle, std::ptr::null_mut()) == FALSE {
        return Err(crate::teb::last_error());
    }
    let reader = Source {
        printer: handle as usize,
        position: 0,
        stopped: false,
        allocated: n,
        modes: vec![Mode {
            last_page: 0,
            bytes: data,
        }],
    };
    {
        let state = spooler().lock().unwrap_or_else(|e| e.into_inner());
        let opened = state
            .handles
            .get(&reader.printer)
            .ok_or(ERROR_INVALID_HANDLE)?;
        let OpenHandleKind::Job { job_id, .. } = &opened.kind else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        let job = state
            .jobs
            .iter()
            .find(|j| j.id == *job_id)
            .ok_or(ERROR_INVALID_HANDLE)?;
        if expected.is_some_and(|s| {
            !job.printer_name
                .eq_ignore_ascii_case(strip_local_server_prefix(&s))
        }) {
            return Err(spool::state::ERROR_INVALID_PRINTER_NAME);
        }
    }
    let token = NEXT.fetch_add(4, Ordering::Relaxed);
    let mut all = sources().lock().unwrap();
    all.try_reserve(1)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    all.insert(token, reader);
    Ok(token)
}

impl Source {
    unsafe fn read(&mut self, bytes: &mut [u8]) -> bool {
        let mut read = 0;
        if spool::ReadPrinter(
            self.printer as HANDLE,
            bytes.as_mut_ptr().cast(),
            bytes.len() as u32,
            &mut read,
        ) == FALSE
            || read as usize != bytes.len()
        {
            return false;
        }
        self.position += read as i64;
        true
    }
    unsafe fn skip(&mut self, count: u32) -> bool {
        let mut pos = 0;
        let Some(next) = self.position.checked_add(count as i64) else {
            return false;
        };
        if spool::SeekPrinter(self.printer as HANDLE, count as i64, &mut pos, 1, FALSE) == FALSE
            || pos != next
        {
            return false;
        }
        self.position = pos;
        true
    }

    unsafe fn next(&mut self) -> bool {
        let mut header = [0u8; 8];
        if !self.read(&mut header) {
            return false;
        }
        let id = u32::from_le_bytes(header[..4].try_into().unwrap());
        let size = u32::from_le_bytes(header[4..].try_into().unwrap());
        if id == 0x10000 {
            return self.position == 8 && size >= 16 && self.skip(size - 8);
        }
        if id == EMRI_DEVMODE {
            if size < 72 || size > 65535 + 220 || self.allocated + size as usize > 64 * 1024 * 1024
            {
                return false;
            }
            let mut bytes = vec![0; size as usize].into_boxed_slice();
            if !self.read(&mut bytes) || mode_size(&bytes) != Some(bytes.len()) {
                return false;
            }
            let page = self.modes.last().unwrap().last_page;
            let count = self.modes.len();
            if count >= 2 && self.modes[count - 2].last_page == page {
                self.allocated -= self.modes.pop().unwrap().bytes.len();
            }
            if self.modes.try_reserve(1).is_err() {
                return false;
            }
            self.allocated += bytes.len();
            self.modes.push(Mode {
                last_page: page,
                bytes,
            });
            return true;
        }
        if !self.skip(size) {
            return false;
        }
        if matches!(id, 1 | 9 | 10 | 11 | 13 | 14) {
            let mode = self.modes.last_mut().unwrap();
            mode.last_page = mode.last_page.saturating_add(1);
        }
        true
    }
    unsafe fn select(&mut self, page: u32) -> Option<(*mut u8, *mut u8)> {
        while self.modes.last()?.last_page < page {
            if self.stopped || !self.next() {
                self.stopped = true;
                return None;
            }
        }
        let i = self.modes.partition_point(|d| d.last_page < page);
        let current = self.modes[i].bytes.as_mut_ptr();
        let previous = if i > 0 && self.modes[i - 1].last_page == page - 1 {
            self.modes[i - 1].bytes.as_mut_ptr()
        } else {
            current
        };
        Some((current, previous))
    }
}

pub unsafe extern "win64" fn GdiGetSpoolFileHandle(
    printer: LPCWSTR,
    devmode: *const u8,
    name: LPCWSTR,
) -> HANDLE {
    match open(printer, devmode, name) {
        Ok(token) => token as HANDLE,
        Err(code) => {
            crate::teb::set_last_error(code);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn GdiDeleteSpoolFileHandle(file: HANDLE) -> BOOL {
    let old = sources().lock().unwrap().remove(&(file as usize));
    if old.is_none() {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
    }
    old.is_some() as BOOL
}

pub unsafe extern "win64" fn GdiGetDevmodeForPage(
    file: HANDLE,
    page: u32,
    current: *mut *mut u8,
    previous: *mut *mut u8,
) -> BOOL {
    if (!current.is_null() && !guest_buffer(current, 1, true))
        || (!previous.is_null() && !guest_buffer(previous, 1, true))
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut all = sources().lock().unwrap();
    let Some(reader) = all.get_mut(&(file as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some((a, b)) = reader.select(page) else {
        crate::teb::set_last_error(err::ERROR_INVALID_DATA);
        return FALSE;
    };
    if !current.is_null() {
        current.write_unaligned(a);
    }
    if !previous.is_null() {
        previous.write_unaligned(b);
    }
    TRUE
}
