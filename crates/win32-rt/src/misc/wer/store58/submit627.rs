//! AMD64 wer.dll 10.0.10240.18519, Wer.pdb B8489DB7F9B646C894B809DC3161F32B1.
//! Store submission during Sysprep, with a loaded or on-disk queue report. The
//! Sysprep lock skips MachineId::GetMachineId (6cd7); denied consent selects
//! the local disabled path before UI, transport or archival (33f37..33f6e).

use super::super::{
    archive271::E_STORE_USER_QUEUE, recovery466, wer110, WER_CONSENT_DENIED, WER_DISABLED,
    WER_REPORT_CANCELLED, WER_REPORT_CRITICAL, WER_REPORT_FAILED,
};
use super::{
    hresult_from_win32, resolve_report_path, store58_state, wer_state, ERROR_INVALID_STATE,
    E_STORE_MACHINE_QUEUE,
};
use crate::handles::{self, KObject, MutexObj, Waitable};
use crate::kernel32::{
    file::staging::FixedDirectory,
    guest::{RecordInput, WatchedDword},
};
use crate::types::{err, E_FAIL, E_INVALIDARG, E_NOTIMPL, HANDLE, HRESULT, LPCWSTR, S_OK};
use std::sync::Arc;

// TryReportLock (191c8): share the guest Global\<ReportIdentifier> mutex
// namespace. Keep a private reference across callbacks, not a numeric handle
// the callback can close and replace.
struct ReportLock {
    object: Arc<dyn KObject>,
}

impl ReportLock {
    fn acquire(id: &str) -> Result<Self, HRESULT> {
        if id.len() != 36
            || !id.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            })
        {
            return Err(E_NOTIMPL);
        }
        let name = format!(r"Global\{id}");
        let owner = crate::teb::current_tid();
        if owner == 0 {
            return Err(E_FAIL);
        }
        let object = {
            let mut names = crate::thread::defer_lock(handles::named_objects());
            let object = match names.get(&name).filter(|obj| obj.has_open_handles()) {
                Some(obj) if obj.as_any().is::<MutexObj>() => Arc::clone(obj),
                Some(_) => return Err(hresult_from_win32(err::ERROR_INVALID_HANDLE)),
                None => {
                    // CreateMutexW(NULL, TRUE, name) owns a new mutex before
                    // publishing it. The zero-time wait below is unconditional.
                    let obj: Arc<dyn KObject> =
                        Arc::new(MutexObj::new(owner, 1, Some(name.clone())));
                    names.insert(name, Arc::clone(&obj));
                    obj
                }
            };
            object.on_handle_open();
            object
        };
        let mutex = object.as_any().downcast_ref::<MutexObj>().unwrap();
        let guard = handles::wait_lock();
        if !mutex.is_signaled(&guard, owner) || mutex.state.get(&guard).1 == u32::MAX {
            drop(guard);
            object.on_handle_close();
            return Err(hresult_from_win32(err::ERROR_ALREADY_EXISTS));
        }
        mutex.acquire(&guard, owner);
        drop(guard);
        Ok(Self { object })
    }
}

impl Drop for ReportLock {
    fn drop(&mut self) {
        // ReleaseReportLock (195b6) closes the handle only. If a guest
        // holds another handle, it can observe the acquired recursion.
        self.object.on_handle_close();
    }
}

// 6f69 passes the original key to UpdateReportInStore. Unlike LoadReport,
// 1ce82 formats "<key>\Report.wer.tmp" relative to the current directory.
// If its parent is absent the update fails and 6f73 preserves SubmitReport's
// result. Never overwrite a same-named directory or serialize a partial report.
fn missing_update_parent(key: &str) -> bool {
    let cwd = crate::path::cwd();
    let Some(root) = crate::path::fixed_mount_root(&cwd) else {
        return false;
    };
    let Ok(parent) = FixedDirectory::open(&cwd, &root) else {
        return false;
    };
    matches!(
        parent.child(key),
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND)
    )
}

// 6d54 calls WerpLoadReportInternal for a null caller handle. The temporary
// report closes at 6ff2 after the private mutex handle, including on error.
struct Loaded(HANDLE);

impl Drop for Loaded {
    fn drop(&mut self) {
        unsafe { super::WerReportCloseHandle(self.0) };
    }
}

unsafe fn load(directory: &[u16], kind: u32) -> Result<Loaded, HRESULT> {
    let name = String::from_utf16(directory).map_err(|_| E_INVALIDARG)?;
    let root = crate::path::fixed_mount_root(&name).ok_or(E_NOTIMPL)?;
    let folder = FixedDirectory::open(&name, &root).map_err(hresult_from_win32)?;
    let slot = folder
        .lock_reader("Report.wer")
        .map_err(hresult_from_win32)?;
    let bytes = slot
        .read_all(super::MAX_REPORT_WER_BYTES)
        .map_err(hresult_from_win32)?;
    let fields = super::parse_wer_kv_bytes(&bytes)?;
    folder.verify_reader(&slot).map_err(hresult_from_win32)?;
    let handle = super::build_report_from_kv(
        &fields,
        Some(directory),
        Some(super::units_to_boxed_z(directory)),
        kind,
    )?;
    Ok(Loaded(handle))
}

unsafe fn submit(store: HANDLE, key: LPCWSTR, report: HANDLE) -> Result<u32, HRESULT> {
    let raw = RecordInput::wide_bytes(key, 256).map_err(|_| E_INVALIDARG)?;
    let units: Vec<_> = raw
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    let key = String::from_utf16(&units).map_err(|_| E_INVALIDARG)?;
    if key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(E_INVALIDARG);
    }
    let (directory, kind) = {
        let state = store58_state().lock().unwrap_or_else(|e| e.into_inner());
        let queue = state.stores.get(&(store as usize)).ok_or(E_INVALIDARG)?;
        if !matches!(queue.store_type, E_STORE_MACHINE_QUEUE | E_STORE_USER_QUEUE) {
            return Err(E_NOTIMPL);
        }
        (
            resolve_report_path(&queue.root_path, &units)?,
            queue.store_type,
        )
    };
    if !wer110::is_sysprep_locked() || !missing_update_parent(&key) {
        return Err(E_NOTIMPL);
    }
    let loaded = report
        .is_null()
        .then(|| load(&directory, kind))
        .transpose()?;
    let report = loaded.as_ref().map_or(report, |r| r.0);
    let id = {
        let state = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        let r = state.reports.get(&(report as usize)).ok_or(E_FAIL)?;
        if !r.store.loaded
            || r.store.store_type != kind
            || r.store
                .store_location
                .as_deref()
                .and_then(|d| d.strip_suffix(&[0]))
                != Some(&directory[..])
        {
            return Err(E_INVALIDARG);
        }
        if r.store.submitted && r.dispatching {
            // IsReportLocked is already true inside the report's callback.
            return Err(hresult_from_win32(ERROR_INVALID_STATE));
        }
        if r.ext.report_flags & 0x20_0000 != 0 {
            return Err(E_NOTIMPL);
        }
        r.store.report_identifier.clone().ok_or(E_NOTIMPL)?
    };
    let _lock = ReportLock::acquire(&id)?;
    let result = {
        let mut state = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        let r = state.reports.get_mut(&(report as usize)).ok_or(E_FAIL)?;
        if r.store.submitted {
            return Err(hresult_from_win32(ERROR_INVALID_STATE));
        }
        if r.report_type > WER_REPORT_CRITICAL
            || r.submission.final_consent != WER_CONSENT_DENIED
            || r.store.response_url.is_some()
            || r.store.state_text.contains_key("tptoken")
            || r.ext.report_flags & 0x20_0000 != 0
            || !r.files.is_empty()
            || !r.dumps.is_empty()
        {
            return Err(E_NOTIMPL);
        }
        // 0xec88 latches before Event 7. WerpGetReportFinalConsent (8cfe)
        // reads the resolved CSettings value, not the requested WER_CONSENT.
        r.store.submitted = true;
        r.ext.report_flags &= 0x0008_3100;
        r.submission.final_consent = 0;
        if r.submission.cancelled {
            WER_REPORT_CANCELLED
        } else {
            WER_DISABLED
        }
    };
    if result == WER_DISABLED {
        recovery466::run_submit_callbacks_and_recovery(report, result, false, None);
    }
    // UpdateReportInStore errors are ignored at 6f73. A callback may
    // change CWD or create the parent after the preflight. Refuse the
    // unsupported rewrite without changing the completed submit result.
    if !missing_update_parent(&key) {
        log::warn!("wer: unsupported relative report rewrite after submission callback");
    }
    Ok(result)
}

// RVA 0x6c50, ?WerpSubmitReportFromStore@@YAJPEAXPEBG0PEAVIReportUI@@PEAPEAXKPEAW4_WER_SUBMIT_RESULT@@@Z
pub unsafe extern "win64" fn WerpSubmitReportFromStore(
    store: HANDLE,
    key: LPCWSTR,
    report: HANDLE,
    ui: HANDLE,
    archive_key: *mut HANDLE,
    flags: u32,
    out: *mut u32,
) -> HRESULT {
    // Optional at 6ffb. An invalid non-null result must fail before the latch.
    let output = if out.is_null() {
        None
    } else {
        let Some(output) = WatchedDword::capture(out) else {
            return E_INVALIDARG;
        };
        Some(output)
    };
    let result = if store.is_null() || key.is_null() {
        Err(E_INVALIDARG)
    } else if !ui.is_null() || !archive_key.is_null() || flags != 0 {
        Err(E_NOTIMPL)
    } else {
        submit(store, key, report)
    };
    if output.is_some_and(|slot| !slot.write(result.unwrap_or(WER_REPORT_FAILED))) {
        return E_INVALIDARG;
    }
    result.map_or_else(|hr| hr, |_| S_OK)
}
