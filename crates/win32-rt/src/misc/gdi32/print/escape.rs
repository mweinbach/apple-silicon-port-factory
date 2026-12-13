//! Printer escape dispatch. See parent for Wine provenance. Explicit
//! driver requests never load or execute external printer code.
use super::*;

const QUERY: i32 = 8;
const GETEXTENDEDTEXTMETRICS: i32 = 256;
const PASSTHROUGH: i32 = 19;
const POSTSCRIPT_DATA: i32 = 37;
const POSTSCRIPT_PASSTHROUGH: i32 = 4115;

unsafe fn query(size: i32, input: *const u8) -> Option<i32> {
    if size >= 4 && guest_buffer(input, 4, false) {
        Some(input.cast::<i32>().read_unaligned())
    } else if (2..4).contains(&size) && guest_buffer(input, 2, false) {
        Some(input.cast::<u16>().read_unaligned() as i32)
    } else {
        None
    }
}

unsafe fn start_escape(hdc: usize, n: i32, input: *const u8, doc: *mut u8) -> i32 {
    if !(0..32768).contains(&n) {
        return failed(ERROR_INVALID_PARAMETER);
    }
    let mut info = [40usize, 0, 0, 0, 0];
    if !doc.is_null() {
        if !guest_buffer(doc, 40, false) {
            return failed(ERROR_INVALID_PARAMETER);
        }
        info = doc.cast::<[usize; 5]>().read_unaligned();
    }
    let mut name = Vec::new();
    info[1] = if input.is_null() {
        0
    } else {
        if !guest_buffer(input, n as usize, false) {
            return failed(ERROR_INVALID_PARAMETER);
        }
        name.extend_from_slice(std::slice::from_raw_parts(input, n as usize));
        name.push(0);
        name.as_ptr() as usize
    };
    let job = StartDocA(hdc, info.as_ptr().cast());
    if job > 0 {
        StartPage(hdc)
    } else {
        job
    }
}

unsafe fn band(hdc: usize, out: *mut GdiRect) -> i32 {
    if !guest_buffer(out, 1, true) {
        return 0;
    }
    let last = {
        let objects = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
            return 0;
        };
        let Some(job) = current(dc) else { return 0 };
        if !job.start_page(false) {
            return 0;
        }
        let last = job.band.fetch_xor(true, Ordering::AcqRel);
        let (w, h, _, _) = dc.device_metrics();
        out.write_unaligned(if last {
            GdiRect::default()
        } else {
            GdiRect {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            }
        });
        last
    };
    if last {
        EndPage(hdc)
    } else {
        1
    }
}

pub unsafe extern "win64" fn Escape(
    hdc: usize,
    escape: i32,
    count: i32,
    input: *const u8,
    out: *mut u8,
) -> i32 {
    match escape {
        1 => EndPage(hdc),
        2 => AbortDoc(hdc),
        3 => band(hdc, out.cast()),
        GETEXTENDEDTEXTMETRICS => GetETM(hdc, out),
        QUERY => {
            let Some(code) = query(count, input) else {
                return 0;
            };
            if matches!(code, 1 | 2 | 8..=14 | GETEXTENDEDTEXTMETRICS) {
                return 1;
            }
            ExtEscape(hdc, QUERY, count, input, 0, out)
        }
        9 => SetAbortProc(hdc, input as usize),
        10 => start_escape(hdc, count, input, out),
        11 => EndDoc(hdc),
        12..=14 => {
            let point = out.cast::<POINT>();
            if !guest_buffer(point, 1, true) {
                return 0;
            }
            let index = 110 + 2 * (escape - 12);
            point.write_unaligned(POINT {
                x: GetDeviceCaps(hdc, index),
                y: GetDeviceCaps(hdc, index + 1),
            });
            1
        }
        PASSTHROUGH | POSTSCRIPT_PASSTHROUGH => {
            if !guest_buffer(input, 2, false) {
                return 0;
            }
            let n = input.cast::<u16>().read_unaligned() as i32 + 2;
            ExtEscape(hdc, escape, n, input, 0, std::ptr::null_mut())
        }
        _ => ExtEscape(hdc, escape, count, input, 0, out),
    }
}

unsafe fn record(hdc: usize, kind: u32, escape: i32, count: i32, input: *const u8) -> i32 {
    if !(0..=64 * 1024 * 1024).contains(&count)
        || (count != 0 && !guest_buffer(input, count as usize, false))
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let objects = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
        return 0;
    };
    let Some(rec) = &dc.meta else { return 0 };
    if rec.kind == 4 && (kind != 106 || count > 65535 || !(0..=65535).contains(&escape)) {
        return 0;
    }
    let data = if count == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(input, count as usize)
    };
    let payload = if matches!(escape, PASSTHROUGH | POSTSCRIPT_PASSTHROUGH) {
        if count < 2 || u16::from_le_bytes([data[0], data[1]]) as i32 > count - 2 {
            return 0;
        }
        count - 2
    } else {
        count
    };
    if !rec.write(kind, &[escape as u32, count as u32], data, [0, 0, -1, -1]) {
        return 0;
    }
    if rec.kind == 4 {
        1
    } else {
        payload.max(1)
    }
}

pub unsafe extern "win64" fn ExtEscape(
    hdc: usize,
    escape: i32,
    count: i32,
    input: *const u8,
    output_size: i32,
    _out: *mut u8,
) -> i32 {
    if escape == QUERY {
        let Some(code) = query(count, input) else {
            return 0;
        };
        let objects = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
            return 0;
        };
        return (matches!(code, PASSTHROUGH | POSTSCRIPT_PASSTHROUGH | POSTSCRIPT_DATA)
            && (dc.print_queue.is_some() || dc.meta.is_some())) as i32;
    }
    if output_size != 0 {
        return 0;
    }
    record(hdc, 106, escape, count, input)
}

pub unsafe extern "win64" fn DrawEscape(
    hdc: usize,
    escape: i32,
    count: i32,
    input: *const u8,
) -> i32 {
    record(hdc, 105, escape, count, input)
}

pub unsafe extern "win64" fn NamedEscape(
    hdc: usize,
    driver: LPCWSTR,
    escape: i32,
    count: i32,
    input: *const u8,
    output_size: i32,
    out: *mut u8,
) -> i32 {
    if driver.is_null() {
        return ExtEscape(hdc, escape, count, input, output_size, out);
    }
    let Some(name) = crate::user32::guest::text(driver.cast(), false, 32768) else {
        return 0;
    };
    let queue = {
        let objects = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
            return 0;
        };
        dc.print_queue.clone()
    };
    if let Some(q) = queue {
        let state = spool::state::spooler()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let target = String::from_utf16_lossy(&q[..q.len() - 1]);
        let matches = state
            .find_printer(&target)
            .is_some_and(|printer| printer.driver_name.eq_ignore_ascii_case(&name));
        drop(state);
        if matches {
            return ExtEscape(hdc, escape, count, input, output_size, out);
        }
    }
    log::debug!("NamedEscape: no such GDI driver for this device");
    0
}
