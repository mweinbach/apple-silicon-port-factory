// Ported from Wine 11.23 dlls/xpsprint/ (LGPL-2.1-or-later)
//! `xpsprint.dll`: XPS Print API (`StartXpsPrintJob`, `StartXpsPrintJob1`) and COM
//! interfaces (`IXpsPrintJob`, `IXpsPrintJobStream`, `IXpsDocumentPackageTarget`)
//! backed by the `winspool_drv` print spooler.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, register_vtable_once, write_null_out, ComObj, Guid,
    IID_ISequentialStream,
};
use crate::misc::winspool_drv;
use crate::misc::winspool_drv::state::DOC_INFO_1W;
use crate::strings::{from_wide_opt, to_wide_z};
use crate::teb::last_error as get_last_error;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOTIMPL, E_POINTER, HANDLE, HINSTANCE, HRESULT, LPCWSTR, LPVOID, S_OK,
    TRUE,
};

const E_ABORT: HRESULT = 0x8000_4004u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(3, "XpsPrintOrd3"), (5, "XpsPrintOrd5")];

// ---------------------------------------------------------------------------
// GUIDs & exact Windows x64 structures (xpsprint.h, xpsobjectmodel_1.idl)
// ---------------------------------------------------------------------------

pub const IID_IXPS_PRINT_JOB: Guid = guid("5ab89b06-8194-425f-ab3b-d7a96e350161");
pub const IID_IXPS_PRINT_JOB_STREAM: Guid = guid("7a77dc5f-45d6-4dff-9307-d8cb846347ca");
pub const IID_IXPS_DOCUMENT_PACKAGE_TARGET: Guid = guid("3b0b6d38-53ad-41da-b212-d37637a6714e");

pub const XPS_JOB_IN_PROGRESS: u32 = 0;
pub const XPS_JOB_COMPLETED: u32 = 1;
pub const XPS_JOB_CANCELLED: u32 = 2;
pub const XPS_JOB_FAILED: u32 = 3;

pub const XPS_DOCUMENT_TYPE_UNSPECIFIED: u32 = 1;
pub const XPS_DOCUMENT_TYPE_XPS: u32 = 2;
pub const XPS_DOCUMENT_TYPE_OPENXPS: u32 = 3;

const ERROR_PRINT_CANCELLED: u32 = 63;

#[inline]
fn hr_from_win32(err_code: u32) -> HRESULT {
    if err_code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (err_code & 0xFFFF)) as i32
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XPS_JOB_STATUS {
    pub jobId: u32,
    pub currentDocument: i32,
    pub currentPage: i32,
    pub currentPageTotal: i32,
    pub completion: u32,
    pub jobStatus: HRESULT,
}

const _: () = assert!(std::mem::size_of::<XPS_JOB_STATUS>() == 24);

// ---------------------------------------------------------------------------
// Shared job state
// ---------------------------------------------------------------------------

struct XpsJobInner {
    printer_handle: usize,
    job_id: u32,
    progress_event: usize,
    completion_event: usize,
    bytes_written: usize,
    print_ticket: Vec<u8>,
    doc_closed: bool,
    ticket_closed: bool,
    completion: u32,
    job_status: HRESULT,
}

struct SharedXpsJob {
    state: Mutex<XpsJobInner>,
}

impl Drop for SharedXpsJob {
    fn drop(&mut self) {
        let h = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let h = g.printer_handle;
            g.printer_handle = 0;
            h
        };
        if h != 0 {
            unsafe {
                winspool_drv::EndDocPrinter(h as HANDLE);
                winspool_drv::ClosePrinter(h as HANDLE);
            }
        }
    }
}

fn signal_event(ev_raw: usize) {
    if ev_raw != 0 {
        let _ = crate::handles::with_event(ev_raw as HANDLE, |ev| ev.set());
    }
}

// ---------------------------------------------------------------------------
// IXpsPrintJob COM object
// ---------------------------------------------------------------------------

struct XpsPrintJobObj {
    shared: Arc<SharedXpsJob>,
}

static XPS_JOB_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

fn xps_job_vtbl() -> *const usize {
    register_vtable_once(&XPS_JOB_VTBL, || {
        [
            xps_job_qi as *const () as usize,
            com_add_ref::<XpsPrintJobObj> as *const () as usize,
            com_release::<XpsPrintJobObj> as *const () as usize,
            xps_job_cancel as *const () as usize,
            xps_job_get_status as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn xps_job_qi(
    this: *mut ComObj<XpsPrintJobObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IXPS_PRINT_JOB])
}

unsafe extern "win64" fn xps_job_cancel(this: *mut ComObj<XpsPrintJobObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    let (h, comp_ev) = {
        let mut g = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.completion == XPS_JOB_COMPLETED || g.completion == XPS_JOB_CANCELLED {
            return S_OK;
        }
        g.completion = XPS_JOB_CANCELLED;
        g.job_status = hr_from_win32(ERROR_PRINT_CANCELLED);
        g.doc_closed = true;
        g.ticket_closed = true;
        let h = g.printer_handle;
        g.printer_handle = 0;
        (h, g.completion_event)
    };
    if h != 0 {
        winspool_drv::AbortPrinter(h as HANDLE);
        winspool_drv::ClosePrinter(h as HANDLE);
    }
    signal_event(comp_ev);
    S_OK
}

unsafe extern "win64" fn xps_job_get_status(
    this: *mut ComObj<XpsPrintJobObj>,
    job_status: *mut XPS_JOB_STATUS,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if job_status.is_null() {
        return E_POINTER;
    }
    let obj = ComObj::inner(this);
    let st = {
        let g = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        XPS_JOB_STATUS {
            jobId: g.job_id,
            currentDocument: if g.bytes_written > 0 || g.doc_closed { 1 } else { 0 },
            currentPage: if g.bytes_written > 0 || g.doc_closed { 1 } else { 0 },
            currentPageTotal: if g.doc_closed { 1 } else { 0 },
            completion: g.completion,
            jobStatus: g.job_status,
        }
    };
    std::ptr::write_unaligned(job_status, st);
    S_OK
}

// ---------------------------------------------------------------------------
// IXpsPrintJobStream COM object (document stream & print ticket stream)
// ---------------------------------------------------------------------------

struct XpsPrintJobStreamObj {
    shared: Arc<SharedXpsJob>,
    is_ticket: bool,
}

static XPS_STREAM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

fn xps_stream_vtbl() -> *const usize {
    register_vtable_once(&XPS_STREAM_VTBL, || {
        [
            xps_stream_qi as *const () as usize,
            com_add_ref::<XpsPrintJobStreamObj> as *const () as usize,
            com_release::<XpsPrintJobStreamObj> as *const () as usize,
            xps_stream_read as *const () as usize,
            xps_stream_write as *const () as usize,
            xps_stream_close as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn xps_stream_qi(
    this: *mut ComObj<XpsPrintJobStreamObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IXPS_PRINT_JOB_STREAM, IID_ISequentialStream],
    )
}

unsafe extern "win64" fn xps_stream_read(
    _this: *mut ComObj<XpsPrintJobStreamObj>,
    _pv: *mut c_void,
    _cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn xps_stream_write(
    this: *mut ComObj<XpsPrintJobStreamObj>,
    pv: *const c_void,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if cb > 0 && pv.is_null() {
        return E_POINTER;
    }
    let obj = ComObj::inner(this);

    if obj.is_ticket {
        let bytes = if cb > 0 {
            std::slice::from_raw_parts(pv as *const u8, cb as usize)
        } else {
            &[]
        };
        let mut g = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.completion == XPS_JOB_CANCELLED {
            return E_ABORT;
        }
        if g.ticket_closed {
            return E_UNEXPECTED;
        }
        g.print_ticket.extend_from_slice(bytes);
        if !pcb_written.is_null() {
            std::ptr::write_unaligned(pcb_written, cb);
        }
        return S_OK;
    }

    let (h, prog_ev) = {
        let g = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.completion == XPS_JOB_CANCELLED {
            return E_ABORT;
        }
        if g.doc_closed || g.printer_handle == 0 {
            return E_UNEXPECTED;
        }
        (g.printer_handle, g.progress_event)
    };

    let mut written: u32 = 0;
    if cb > 0 {
        let ok = winspool_drv::WritePrinter(h as HANDLE, pv as LPVOID, cb, &mut written);
        if ok == 0 {
            let hr = hr_from_win32(get_last_error());
            let mut g = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            g.completion = XPS_JOB_FAILED;
            g.job_status = hr;
            return hr;
        }
        let mut g = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        g.bytes_written = g.bytes_written.saturating_add(written as usize);
    }
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, written);
    }
    signal_event(prog_ev);
    S_OK
}

unsafe extern "win64" fn xps_stream_close(this: *mut ComObj<XpsPrintJobStreamObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    if obj.is_ticket {
        let mut g = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        g.ticket_closed = true;
        return S_OK;
    }

    let (h, comp_ev) = {
        let mut g = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.doc_closed {
            return S_OK;
        }
        g.doc_closed = true;
        let h = g.printer_handle;
        g.printer_handle = 0;
        if g.completion == XPS_JOB_IN_PROGRESS {
            g.completion = XPS_JOB_COMPLETED;
            g.job_status = S_OK;
        }
        (h, g.completion_event)
    };

    if h != 0 {
        winspool_drv::EndDocPrinter(h as HANDLE);
        winspool_drv::ClosePrinter(h as HANDLE);
    }
    signal_event(comp_ev);
    S_OK
}

// ---------------------------------------------------------------------------
// IXpsDocumentPackageTarget COM object (for StartXpsPrintJob1)
// ---------------------------------------------------------------------------

struct XpsDocPkgTargetObj {
    shared: Arc<SharedXpsJob>,
}

static XPS_TARGET_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

fn xps_target_vtbl() -> *const usize {
    register_vtable_once(&XPS_TARGET_VTBL, || {
        [
            xps_target_qi as *const () as usize,
            com_add_ref::<XpsDocPkgTargetObj> as *const () as usize,
            com_release::<XpsDocPkgTargetObj> as *const () as usize,
            xps_target_get_writer as *const () as usize,
            xps_target_get_factory as *const () as usize,
            xps_target_get_xps_type as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn xps_target_qi(
    this: *mut ComObj<XpsDocPkgTargetObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IXPS_DOCUMENT_PACKAGE_TARGET])
}

unsafe extern "win64" fn xps_target_get_writer(
    this: *mut ComObj<XpsDocPkgTargetObj>,
    _document_part: *mut c_void,
    _control_part: *mut c_void,
    writer: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if writer.is_null() {
        return E_POINTER;
    }
    write_null_out(writer);
    let _ = &ComObj::inner(this).shared;
    E_NOTIMPL
}

unsafe extern "win64" fn xps_target_get_factory(
    this: *mut ComObj<XpsDocPkgTargetObj>,
    factory: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    E_NOTIMPL
}

unsafe extern "win64" fn xps_target_get_xps_type(
    this: *mut ComObj<XpsDocPkgTargetObj>,
    document_type: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if document_type.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(document_type, XPS_DOCUMENT_TYPE_XPS);
    S_OK
}

// ---------------------------------------------------------------------------
// Internal spooler job creation helper
// ---------------------------------------------------------------------------

unsafe fn open_xps_spool_job(
    printer_name: LPCWSTR,
    job_name: LPCWSTR,
    output_file_name: LPCWSTR,
    progress_event: HANDLE,
    completion_event: HANDLE,
) -> Result<Arc<SharedXpsJob>, HRESULT> {
    let Some(pname) = from_wide_opt(printer_name) else {
        return Err(E_POINTER);
    };
    if pname.is_empty() {
        return Err(E_INVALIDARG);
    }

    let mut pname_w = to_wide_z(&pname);
    let mut hprinter: HANDLE = std::ptr::null_mut();
    if winspool_drv::OpenPrinterW(pname_w.as_mut_ptr(), &mut hprinter, std::ptr::null_mut()) == 0 {
        return Err(hr_from_win32(get_last_error()));
    }
    if hprinter.is_null() {
        return Err(E_HANDLE);
    }

    let jname = from_wide_opt(job_name).unwrap_or_else(|| "XPS Print Document".to_string());
    let mut jname_w = to_wide_z(&jname);
    let mut out_w = from_wide_opt(output_file_name).filter(|s| !s.is_empty()).map(|s| to_wide_z(&s));
    let mut dtype_w = to_wide_z("XPS_PASS");

    let doc = DOC_INFO_1W {
        pDocName: jname_w.as_mut_ptr(),
        pOutputFile: out_w
            .as_mut()
            .map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDatatype: dtype_w.as_mut_ptr(),
    };

    let job_id = winspool_drv::StartDocPrinterW(
        hprinter,
        1,
        (&doc as *const DOC_INFO_1W) as *mut u8,
    );
    if job_id == 0 {
        let hr = hr_from_win32(get_last_error());
        winspool_drv::ClosePrinter(hprinter);
        return Err(hr);
    }

    Ok(Arc::new(SharedXpsJob {
        state: Mutex::new(XpsJobInner {
            printer_handle: hprinter as usize,
            job_id,
            progress_event: progress_event as usize,
            completion_event: completion_event as usize,
            bytes_written: 0,
            print_ticket: Vec::new(),
            doc_closed: false,
            ticket_closed: false,
            completion: XPS_JOB_IN_PROGRESS,
            job_status: S_OK,
        }),
    }))
}

// ---------------------------------------------------------------------------
// Exported DLL entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllMain(
    _hinst: HINSTANCE,
    _reason: u32,
    _reserved: LPVOID,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn XpsPrintOrd3(_a0: usize, _a1: usize) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn XpsPrintOrd5(_a0: usize, _a1: usize) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn StartXpsPrintJob(
    printer_name: LPCWSTR,
    job_name: LPCWSTR,
    output_file_name: LPCWSTR,
    progress_event: HANDLE,
    completion_event: HANDLE,
    _printable_pages_on: *const u8,
    _printable_pages_on_count: u32,
    xps_print_job: *mut *mut c_void,
    document_stream: *mut *mut c_void,
    print_ticket_stream: *mut *mut c_void,
) -> HRESULT {
    write_null_out(xps_print_job);
    write_null_out(document_stream);
    write_null_out(print_ticket_stream);

    if printer_name.is_null() || xps_print_job.is_null() || document_stream.is_null() {
        return E_POINTER;
    }

    let shared = match open_xps_spool_job(
        printer_name,
        job_name,
        output_file_name,
        progress_event,
        completion_event,
    ) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let job_ptr = ComObj::new(
        xps_job_vtbl(),
        XpsPrintJobObj {
            shared: Arc::clone(&shared),
        },
    );
    let doc_ptr = ComObj::new(
        xps_stream_vtbl(),
        XpsPrintJobStreamObj {
            shared: Arc::clone(&shared),
            is_ticket: false,
        },
    );

    std::ptr::write_unaligned(xps_print_job, job_ptr as *mut c_void);
    std::ptr::write_unaligned(document_stream, doc_ptr as *mut c_void);

    if !print_ticket_stream.is_null() {
        let ticket_ptr = ComObj::new(
            xps_stream_vtbl(),
            XpsPrintJobStreamObj {
                shared,
                is_ticket: true,
            },
        );
        std::ptr::write_unaligned(print_ticket_stream, ticket_ptr as *mut c_void);
    }

    signal_event(progress_event as usize);
    S_OK
}

pub unsafe extern "win64" fn StartXpsPrintJob1(
    printer_name: LPCWSTR,
    job_name: LPCWSTR,
    output_file_name: LPCWSTR,
    progress_event: HANDLE,
    completion_event: HANDLE,
    xps_print_job: *mut *mut c_void,
    print_content_receiver: *mut *mut c_void,
) -> HRESULT {
    write_null_out(xps_print_job);
    write_null_out(print_content_receiver);

    if printer_name.is_null() || xps_print_job.is_null() || print_content_receiver.is_null() {
        return E_POINTER;
    }

    let shared = match open_xps_spool_job(
        printer_name,
        job_name,
        output_file_name,
        progress_event,
        completion_event,
    ) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let job_ptr = ComObj::new(
        xps_job_vtbl(),
        XpsPrintJobObj {
            shared: Arc::clone(&shared),
        },
    );
    let target_ptr = ComObj::new(xps_target_vtbl(), XpsDocPkgTargetObj { shared });

    std::ptr::write_unaligned(xps_print_job, job_ptr as *mut c_void);
    std::ptr::write_unaligned(print_content_receiver, target_ptr as *mut c_void);

    signal_event(progress_event as usize);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;

    #[test]
    fn xpsprint_start_write_close_and_events() {
        unsafe {
            assert_eq!(DllMain(std::ptr::null_mut(), 1, std::ptr::null_mut()), TRUE);
            assert_eq!(XpsPrintOrd3(0, 0), E_NOTIMPL);
            assert_eq!(XpsPrintOrd5(0, 0), E_NOTIMPL);

            // Null arguments -> E_POINTER
            assert_eq!(
                StartXpsPrintJob(
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                E_POINTER
            );

            // Create real Win32 events to verify progress + completion signaling
            let prog_ev = crate::handles::insert(std::sync::Arc::new(crate::handles::Event::new(
                true, false, None,
            )));
            let comp_ev = crate::handles::insert(std::sync::Arc::new(crate::handles::Event::new(
                true, false, None,
            )));

            let printer = to_wide_z("Microsoft Print to PDF");
            let doc_name = to_wide_z("XPS Test Doc");
            let mut job: *mut c_void = std::ptr::null_mut();
            let mut doc_stream: *mut c_void = std::ptr::null_mut();
            let mut ticket_stream: *mut c_void = std::ptr::null_mut();

            let hr = StartXpsPrintJob(
                printer.as_ptr(),
                doc_name.as_ptr(),
                std::ptr::null(),
                prog_ev,
                comp_ev,
                std::ptr::null(),
                0,
                &mut job,
                &mut doc_stream,
                &mut ticket_stream,
            );
            assert_eq!(hr, S_OK);
            assert!(!job.is_null());
            assert!(!doc_stream.is_null());
            assert!(!ticket_stream.is_null());

            // Progress event signaled on start, completion event not yet signaled
            assert!(crate::handles::with_event(prog_ev, |e| e.try_take()).unwrap_or(false));
            assert!(!crate::handles::with_event(comp_ev, |e| e.try_take()).unwrap_or(true));

            // Write ticket & document payload via COM vtables
            let ticket_xml = b"<psf:PrintTicket/>";
            let mut written = 0u32;
            let hr_tw = xps_stream_write(
                ticket_stream as *mut ComObj<XpsPrintJobStreamObj>,
                ticket_xml.as_ptr() as *const c_void,
                ticket_xml.len() as u32,
                &mut written,
            );
            assert_eq!(hr_tw, S_OK);
            assert_eq!(written as usize, ticket_xml.len());
            assert_eq!(
                xps_stream_close(ticket_stream as *mut ComObj<XpsPrintJobStreamObj>),
                S_OK
            );

            let payload = b"XPS document bytes";
            let hr_dw = xps_stream_write(
                doc_stream as *mut ComObj<XpsPrintJobStreamObj>,
                payload.as_ptr() as *const c_void,
                payload.len() as u32,
                &mut written,
            );
            assert_eq!(hr_dw, S_OK);
            assert_eq!(written as usize, payload.len());

            // Close document stream -> completes job & signals completion event
            assert_eq!(
                xps_stream_close(doc_stream as *mut ComObj<XpsPrintJobStreamObj>),
                S_OK
            );
            assert!(crate::handles::with_event(comp_ev, |e| e.try_take()).unwrap_or(false));

            let mut status = XPS_JOB_STATUS::default();
            assert_eq!(
                xps_job_get_status(job as *mut ComObj<XpsPrintJobObj>, &mut status),
                S_OK
            );
            assert_ne!(status.jobId, 0);
            assert_eq!(status.completion, XPS_JOB_COMPLETED);
            assert_eq!(status.jobStatus, S_OK);

            // Release all COM objects cleanly
            assert_eq!(com_call_release(ticket_stream), 0);
            assert_eq!(com_call_release(doc_stream), 0);
            assert_eq!(com_call_release(job), 0);
            let _ = crate::handles::close(prog_ev);
            let _ = crate::handles::close(comp_ev);
        }
    }

    #[test]
    fn xpsprint_cancel_and_start_job1() {
        unsafe {
            let printer = to_wide_z("Microsoft Print to PDF");
            let mut job: *mut c_void = std::ptr::null_mut();
            let mut target: *mut c_void = std::ptr::null_mut();

            let hr = StartXpsPrintJob1(
                printer.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut job,
                &mut target,
            );
            assert_eq!(hr, S_OK);
            assert!(!job.is_null());
            assert!(!target.is_null());

            let mut doc_type = 0u32;
            assert_eq!(
                xps_target_get_xps_type(target as *mut ComObj<XpsDocPkgTargetObj>, &mut doc_type),
                S_OK
            );
            assert_eq!(doc_type, XPS_DOCUMENT_TYPE_XPS);

            let mut factory: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                xps_target_get_factory(target as *mut ComObj<XpsDocPkgTargetObj>, &mut factory),
                E_NOTIMPL
            );
            assert!(factory.is_null());

            assert_eq!(xps_job_cancel(job as *mut ComObj<XpsPrintJobObj>), S_OK);
            let mut status = XPS_JOB_STATUS::default();
            assert_eq!(
                xps_job_get_status(job as *mut ComObj<XpsPrintJobObj>, &mut status),
                S_OK
            );
            assert_eq!(status.completion, XPS_JOB_CANCELLED);

            assert_eq!(com_call_release(target), 0);
            assert_eq!(com_call_release(job), 0);
        }
    }
}
