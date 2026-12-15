//! Win10 10240.18519 AMD64 wer.dll, Wer.pdb B8489DB7F9B646C894B809DC3161F32B1.
//! FetchResponseTemplate (0x1ebd8) requests a GET after UseHTTPS (0x1f5a8).
//! Only an HTTP endpoint owned by this guest can reply.
//! No response is inferred from a URL, a stored report or an idle cancel.

use super::wer_state;
use crate::kernel32::{file::response622::ResponseFile, guest::RecordInput};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, HANDLE, HRESULT, LPCWSTR, S_OK};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const DEBUG: &str = r"Software\Microsoft\Windows\Windows Error Reporting\Debug";
const E_ABORT: HRESULT = 0x8000_4004u32 as i32;
const BUSY: HRESULT = 0x8007_00aau32 as i32;

fn from_error(code: u32) -> HRESULT {
    if code == 0 {
        E_FAIL
    } else if (code as i32) < 0 {
        code as i32
    } else {
        (0x8007_0000 | (code & 0xffff)) as i32
    }
}

fn allow_http() -> bool {
    crate::advapi32::machine_value_transaction(&[(DEBUG, "DoNotUseHTTPS", None)], |values| {
        Ok(matches!(values[0], Some((4, data)) if data.len() == 4 && data != [0; 4]))
    })
    .unwrap_or(false)
}

// CResponse owns one CHttpRequest. Allocate a fresh cancellation generation
// for every request (ResetEvent at 0x55f18), independent of submission state.
struct Request {
    key: usize,
    cancel: Arc<AtomicBool>,
}

impl Request {
    fn start(handle: HANDLE, post: bool) -> Result<Self, HRESULT> {
        let key = handle as usize;
        let mut state = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        let report = state.reports.get_mut(&key).ok_or(E_INVALIDARG)?;
        if report.download.is_some() {
            return Err(BUSY);
        }
        if post && report.store.loaded {
            // The store reader doesn't retain every CResponse field.
            return Err(E_NOTIMPL);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        report.download = Some(cancel.clone());
        Ok(Self { key, cancel })
    }

    // The receive finishes before the synchronous file write. Cancellation
    // ordered after this point cannot undo the write (0x1ed73).
    fn received(&self) -> bool {
        let state = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        state
            .reports
            .get(&self.key)
            .and_then(|report| report.download.as_ref())
            .is_some_and(|active| {
                Arc::ptr_eq(active, &self.cancel) && !active.load(Ordering::Acquire)
            })
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let mut state = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(report) = state.reports.get_mut(&self.key) {
            if report
                .download
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &self.cancel))
            {
                report.download = None;
            }
        }
    }
}

// RVA 0x7630, ?WerpCancelResponseDownload@@YAJPEAX@Z. AbortRequest
// (0x5721c) wakes WaitForLastAsyncCompletion (0x54cbb -> E_ABORT).
pub unsafe extern "win64" fn WerpCancelResponseDownload(handle: HANDLE) -> HRESULT {
    let state = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = state.reports.get(&(handle as usize)) else {
        return E_INVALIDARG;
    };
    if let Some(cancel) = &report.download {
        cancel.store(true, Ordering::Release);
    }
    S_OK
}

// GetResponseXMLPostData (0x1eed0) on a fresh CResponse (0x1d778)
// omits the seven response-dependent fields. UtilGetManufacturerInformation
// (0x4b068) uses only this registry key. In particular, never fall back to
// the host-derived BIOS key. The byte stream includes the final UTF-8 NUL.
fn fresh_body() -> Result<Vec<u8>, HRESULT> {
    const KEY: &str = r"SYSTEM\CurrentControlSet\Control\SystemInformation";
    let fields = [
        (KEY, "SystemManufacturer", None),
        (KEY, "SystemProductName", None),
    ];
    crate::advapi32::machine_value_transaction(&fields, |values| {
        let mut body = Vec::new();
        for ((_, name, _), value) in fields.iter().zip(values) {
            let Some((ty, data)) = *value else { continue };
            if ty != 1 || data.len() > 1024 || data.len() % 2 != 0 {
                return Err(13);
            }
            let units: Vec<_> = data
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .take_while(|&u| u != 0)
                .collect();
            if !units.is_empty() {
                let text = String::from_utf16(&units).map_err(|_| 13u32)?;
                if !body.is_empty() {
                    body.push(b'&');
                }
                body.extend_from_slice(name.as_bytes());
                body.push(b'=');
                body.extend_from_slice(text.as_bytes());
            }
        }
        body.push(0);
        Ok(body)
    })
    .map_err(from_error)
}

unsafe fn fetch(handle: HANDLE, url: LPCWSTR, output: HANDLE, post: bool) -> Result<(), HRESULT> {
    if output.is_null() || (!post && url.is_null()) {
        return Err(E_INVALIDARG);
    }
    let request = Request::start(handle, post)?;
    if url.is_null() {
        return Err(E_NOTIMPL); // automatic response URL
    }
    let bytes = RecordInput::wide_bytes(url, 2049).map_err(|_| E_INVALIDARG)?;
    let units = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]));
    let url = String::from_utf16(&units.collect::<Vec<_>>()).map_err(|_| E_INVALIDARG)?;
    if url.is_empty() {
        return Err(E_INVALIDARG);
    }
    if !url.starts_with("http://127.0.0.1:") {
        return Err(E_NOTIMPL);
    }
    if !post && !allow_http() {
        return Err(E_INVALIDARG);
    }
    let file = (output as usize != usize::MAX)
        .then(|| ResponseFile::capture(output))
        .transpose()
        .map_err(from_error)?;
    let body = post.then(fresh_body).transpose()?;
    let result = crate::misc::httpapi::local_request(&url, body.as_deref(), &request.cancel);
    if !request.received() {
        return Err(E_ABORT);
    }
    // GetHttpStatusAndWriteHttpResposeData, 0x1e559..0x1e6de.
    let (status, data) = result.map_err(from_error)?;
    match status {
        200 => {
            if let Some(file) = file {
                if file.write(&data).map_err(from_error)? != data.len() {
                    return Err(from_error(112)); // ERROR_DISK_FULL
                }
            }
            Ok(())
        }
        404 | 500 => Err(BUSY),
        _ => Err(E_FAIL),
    }
}

// RVA 0x7570, ?WerpDownloadResponseTemplate@@YAJPEAXPEBG0@Z.
pub unsafe extern "win64" fn WerpDownloadResponseTemplate(
    handle: HANDLE,
    url: LPCWSTR,
    output: HANDLE,
) -> HRESULT {
    fetch(handle, url, output, false).map_or_else(|hr| hr, |_| S_OK)
}

// RVA 0x7480, ?WerpDownloadResponse@@YAJPEAX0PEBGHKK1@Z. With an explicit
// URL, FetchResponseXml skips CreateResponseXmlUrl and its four parameters.
pub unsafe extern "win64" fn WerpDownloadResponse(
    handle: HANDLE,
    output: HANDLE,
    url: LPCWSTR,
    _response_id: i32,
    _primary: u32,
    _secondary: u32,
    _manufacturer: LPCWSTR,
) -> HRESULT {
    fetch(handle, url, output, true).map_or_else(|hr| hr, |_| S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null_mut;

    #[test]
    fn cancel_is_scoped_to_one_report_and_one_download() {
        unsafe {
            let create = || {
                let mut report = null_mut();
                assert_eq!(
                    super::super::WerReportCreate(
                        to_wide_z("LocalResponse").as_ptr(),
                        1,
                        null_mut(),
                        &mut report
                    ),
                    S_OK
                );
                report
            };
            let first = create();
            let second = create();
            let a = Request::start(first, false).unwrap();
            let b = Request::start(second, true).unwrap();
            assert!(matches!(Request::start(first, true), Err(BUSY)));
            assert_eq!(WerpCancelResponseDownload(first), S_OK);
            assert!(a.cancel.load(Ordering::Acquire));
            assert!(!a.received());
            assert!(b.received());
            drop(a);
            assert_eq!(WerpCancelResponseDownload(first), S_OK);
            let next = Request::start(first, true).unwrap();
            assert!(next.received());
            assert_eq!(super::super::WerReportCloseHandle(first), S_OK);
            assert!(next.cancel.load(Ordering::Acquire));
            assert!(!next.received());
            assert_eq!(WerpCancelResponseDownload(first), E_INVALIDARG);
            assert!(b.received());
            assert_eq!(super::super::WerReportCloseHandle(second), S_OK);
        }
    }
}
