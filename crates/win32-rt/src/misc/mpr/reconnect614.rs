//! AMD64 mpr.dll 26100.1882 #4..#7 forward through the MPR API set to
//! mprext.dll 26100.1 (PDB B219071773BD30D02C4BB5C962B28B671). Its worker
//! ordinals differ from MPR's. The callers at fb17, 8bb3, c786 and c594
//! establish the argument order. No provider login or network I/O here.
use super::property374::{
    interactive, revalidate_owner, sanitize_dialog_text, validate_owner, TemplateBuilder,
};
use crate::{
    handles::{self, Event},
    kernel32::{
        guest::{OutputBatch, RecordInput},
        process,
    },
    misc::{combase::interface::InputWatch, cryptui},
    strings::to_wide_z,
    teb::{last_error, set_last_error, thread_id},
    types::{err, BOOL, HANDLE, HWND, LPCWSTR, TRUE},
    user32::{self, controls, dialog, message, misc, window, wm, ws, LPARAM, LRESULT, MSG, WPARAM},
};
use std::{
    collections::HashMap,
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
};

const CANCELLED: u32 = 1223;
const UPDATE: u32 = 0x4c8;
const STATUS_ID: i32 = 0x1b68;
const IDCANCEL: i32 = 2;
const PARAM_SIZE: usize = 0x48; // WNetRestoreAllConnectionsW, LocalAlloc at 8863

unsafe fn label(ptr: LPCWSTR) -> Result<String, u32> {
    if ptr.is_null() {
        return Ok(String::new());
    }
    read_label(ptr, 0x30c)
}

unsafe fn read_label(ptr: LPCWSTR, limit: usize) -> Result<String, u32> {
    let bytes = RecordInput::wide_bytes(ptr, limit)?;
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_DATA)?;
    Ok(sanitize_dialog_text(&text, 0x30c))
}

// DoProfileErrorDialogWorker 1810..1aa5: system message, cancellation
// resource or per-thread WNetGetLastErrorW, followed by MB_ICONWARNING.
unsafe fn warning(
    owner: HWND,
    local: LPCWSTR,
    remote: LPCWSTR,
    provider: LPCWSTR,
    code: u32,
) -> Result<(), u32> {
    let original = validate_owner(owner)?;
    let mut local = label(local)?;
    if local.is_empty() {
        local = "Network connection".into();
    }
    let remote = label(remote)?;
    let (provider, detail) = match code {
        1208 => super::LAST_WNET_ERROR.with(|slot| {
            let e = slot.borrow();
            (
                sanitize_dialog_text(&e.provider, 259),
                sanitize_dialog_text(&e.description, 259),
            )
        }),
        CANCELLED => (label(provider)?, "The operation was canceled.".into()),
        _ => (
            label(provider)?,
            process::system_message(code)
                .ok_or(err::ERROR_MR_MID_NOT_FOUND)?
                .to_owned(),
        ),
    };
    let text = format!("Could not reconnect {local} to {remote}.\r\n{provider}: {detail}");
    if text.encode_utf16().count() >= 0x30c {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    revalidate_owner(owner, original.as_ref())?;
    let result = cryptui::show_warning(owner, "Restoring Network Connections", &text);
    if result == 0 {
        Ok(())
    } else {
        Err(result)
    }
}

pub(super) unsafe extern "win64" fn profile(
    owner: HWND,
    local: LPCWSTR,
    remote: LPCWSTR,
    provider: LPCWSTR,
    code: u32,
) {
    if let Err(e) = warning(owner, local, remote, provider, code) {
        set_last_error(e);
    }
}

// Resolve event identity and rights before modal dispatch. A closed and
// recycled handle must never signal an unrelated operation.
struct Signal(usize, Arc<Event>);
impl Signal {
    fn capture(raw: usize) -> Result<Self, u32> {
        let h = raw as HANDLE;
        let event = handles::get_as::<Event>(h).ok_or(err::ERROR_INVALID_HANDLE)?;
        handles::event_access(h, handles::EVENT_MODIFY_STATE)?;
        Ok(Self(raw, event))
    }

    fn set(&self) -> Result<(), u32> {
        let current = Self::capture(self.0)?;
        if !Arc::ptr_eq(&current.1, &self.1) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        self.1.set();
        Ok(())
    }
}

struct Session {
    key: usize,
    tid: u32,
    input: RecordInput,
    outputs: OutputBatch<2>,
    ready: Signal,
    dialog: OnceLock<Arc<window::Window>>,
    init_error: OnceLock<u32>,
    closed: AtomicBool,
    pending: Mutex<Vec<(usize, usize, InputWatch)>>,
}

// WNetRestoreAllConnectionsW issues #6 and #7 from a worker thread. Only
// hold the registry lock to reserve a record or borrow its current session.
static ACTIVE: Mutex<Option<HashMap<usize, Arc<Session>>>> = Mutex::new(None);

struct Registration(usize);
impl Drop for Registration {
    fn drop(&mut self) {
        let _removed = crate::thread::defer_lock(&ACTIVE)
            .as_mut()
            .unwrap()
            .remove(&self.0);
    }
}

fn lookup(key: usize) -> Option<Arc<Session>> {
    crate::thread::defer_lock(&ACTIVE)
        .as_ref()?
        .get(&key)
        .cloned()
}

fn by_dialog(h: usize) -> Option<Arc<Session>> {
    let w = window::get(h)?;
    crate::thread::defer_lock(&ACTIVE)
        .as_ref()?
        .values()
        .find(|s| s.dialog.get().is_some_and(|d| Arc::ptr_eq(d, &w)))
        .cloned()
}

// Both #7 and callers posting 0x4c8 directly borrow the text until dispatch.
// Enqueue under the same lock as its watch so simultaneous posts of the
// same address cannot exchange generations. Queue::post invokes no callbacks.
fn post_update(queue: &message::Queue, msg: MSG) -> BOOL {
    use crate::kernel32::guest::fail;
    let Some(session) = by_dialog(msg.hwnd) else {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    let addr = msg.wparam;
    let (len, watch) = unsafe {
        if let Err(code) = session.hwnd(session.key) {
            return fail(code);
        }
        let Ok(anchor) = InputWatch::capture(addr, 2) else {
            return fail(err::ERROR_NOACCESS);
        };
        let bytes = match RecordInput::wide_bytes(addr as LPCWSTR, 0x30c) {
            Ok(bytes) => bytes,
            Err(code) => return fail(code),
        };
        let len = bytes.len() + 2;
        let Ok(watch) = InputWatch::capture(addr, len) else {
            return fail(err::ERROR_NOACCESS);
        };
        if !anchor.live() {
            return fail(err::ERROR_NOACCESS);
        }
        (len, watch)
    };
    let mut pending = crate::thread::defer_lock(&session.pending);
    if pending.len() >= 64 {
        return fail(err::ERROR_TOO_MANY_POSTS);
    }
    if session.closed.load(Ordering::Acquire) {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    pending.push((addr, len, watch));
    queue.post(msg);
    TRUE
}

impl Session {
    unsafe fn hwnd(&self, key: usize) -> Result<HWND, u32> {
        let mut field = [0; 8];
        if !self.input.copy(key as *const u8, &mut field) {
            return Err(err::ERROR_NOACCESS);
        }
        let h = usize::from_le_bytes(field);
        let w = window::get(h).ok_or(err::ERROR_INVALID_WINDOW_HANDLE)?;
        if !self.dialog.get().is_some_and(|d| Arc::ptr_eq(d, &w))
            || self.closed.load(Ordering::Acquire)
            || w.data().destroying
        {
            return Err(err::ERROR_INVALID_WINDOW_HANDLE);
        }
        Ok(h as HWND)
    }

    unsafe fn close(&self, hwnd: HWND, result: isize) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            dialog::EndDialog(hwnd, result);
        }
    }
}

// ShowReconnectDlgProc (1e80). WM_INITDIALOG is passed the caller's
// PARAMETERS, never a host pointer. Signal only after publishing the HWND.
unsafe extern "win64" fn dlg_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let h = hwnd as usize;
    if msg == wm::INITDIALOG {
        let Some(session) = lookup(lp as usize).filter(|s| s.tid == thread_id()) else {
            return 0;
        };
        let Some(w) = window::get(h) else { return 0 };
        if session.dialog.set(w).is_err() {
            return 0;
        }
        let result = if !dialog::set_private_post(h, UPDATE, post_update) {
            Err(err::ERROR_INVALID_WINDOW_HANDLE)
        } else if session.outputs.publish_field(0, &h.to_le_bytes()) {
            session.ready.set()
        } else {
            Err(err::ERROR_NOACCESS)
        };
        if let Err(code) = result {
            let _ = session.init_error.set(code);
            session.close(hwnd, -1);
            set_last_error(code);
        }
        return 1;
    }
    if msg != UPDATE && !(msg == wm::COMMAND && wp as u16 == IDCANCEL as u16) {
        return 0;
    }
    let Some(session) = by_dialog(h) else {
        return 0;
    };
    if msg == wm::COMMAND {
        session.close(hwnd, CANCELLED as isize);
    } else {
        let watch = {
            let mut pending = crate::thread::defer_lock(&session.pending);
            pending
                .iter()
                .position(|(addr, ..)| *addr == wp)
                .map(|i| pending.remove(i))
        };
        // PostMessage borrows the string. Copy at delivery, after hooks,
        // and reject messages for retired mappings or unsolicited pointers.
        if let Some((_, len, watch)) = watch {
            if !watch.live() || session.hwnd(session.key) != Ok(hwnd) {
                return 1;
            }
            if let Ok(text) = read_label(wp as LPCWSTR, len / 2) {
                if watch.live() && !session.closed.load(Ordering::Acquire) {
                    dialog::SetDlgItemTextW(hwnd, STATUS_ID, to_wide_z(&text).as_ptr());
                }
            }
        }
    }
    1
}

unsafe fn run(owner: HWND, key: usize, input: RecordInput, ready: usize) -> Result<u32, u32> {
    let original = validate_owner(owner)?;
    let ready = Signal::capture(ready)?;
    let outputs = OutputBatch::capture([(key, 8), (key + 0x28, 4)]).ok_or(err::ERROR_NOACCESS)?;
    // The output watches must overlap the lifetime of the original input.
    if !input.copy(key as *const u8, &mut [0; 8]) {
        return Err(err::ERROR_NOACCESS);
    }
    if !interactive() && !misc::has_modal_driver() {
        return Err(1459);
    }
    let session = Arc::new(Session {
        key,
        tid: thread_id(),
        input,
        outputs,
        ready,
        dialog: OnceLock::new(),
        init_error: OnceLock::new(),
        closed: AtomicBool::new(false),
        pending: Mutex::new(Vec::new()),
    });
    {
        let mut registry = crate::thread::defer_lock(&ACTIVE);
        let active = registry.get_or_insert_with(HashMap::new);
        if active.len() >= 64
            || active.keys().any(|other| other.abs_diff(key) < PARAM_SIZE)
            || active.values().any(|s| s.tid == session.tid)
        {
            return Err(170); // ERROR_BUSY
        }
        active.insert(key, session.clone());
    }
    let _registration = Registration(key);
    let mut b = TemplateBuilder::new("Restoring Network Connections", 240, 72);
    b.control(0x82, STATUS_ID, 0x80, [10, 10, 220, 32], "");
    b.control(
        0x80,
        IDCANCEL,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [92, 48, 56, 15],
        "Cancel",
    );
    let template = b.finish();
    let proc = user32::register_typed_host_wndproc(dlg_proc);
    revalidate_owner(owner, original.as_ref())?;
    let result =
        dialog::DialogBoxIndirectParamW(null_mut(), template.as_ptr(), owner, proc, key as LPARAM);
    if let Some(&code) = session.init_error.get() {
        return Err(code);
    }
    if result == -1 {
        let e = last_error();
        return Err(if e == 0 { err::ERROR_GEN_FAILURE } else { e });
    }
    if !session.closed.load(Ordering::Acquire) {
        return Err(CANCELLED);
    }
    if result == CANCELLED as isize && !session.outputs.publish_field(1, &CANCELLED.to_le_bytes()) {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(result as u32)
}

// ShowReconnectDialogWorker 1e10: creation failure signals +10; only
// explicit cancellation writes +28. The HWND is left in caller storage.
pub(super) unsafe extern "win64" fn show(owner: HWND, params: *mut u8) -> u32 {
    let key = params as usize;
    let Some(input) = RecordInput::new(key, PARAM_SIZE) else {
        return err::ERROR_NOACCESS;
    };
    let mut header = [0; 24];
    if !input.copy(params, &mut header) {
        return err::ERROR_NOACCESS;
    }
    let ready = usize::from_le_bytes(header[8..16].try_into().unwrap());
    let failed = usize::from_le_bytes(header[16..].try_into().unwrap());
    let failure = Signal::capture(failed).ok();
    match run(owner, key, input, ready) {
        Ok(result) => result,
        Err(code) => {
            if let Some(signal) = failure {
                let _ = signal.set();
            }
            set_last_error(code);
            code
        }
    }
}

pub(super) unsafe extern "win64" fn end(params: *mut u8) {
    let key = params as usize;
    let Some(session) = lookup(key) else {
        return set_last_error(err::ERROR_INVALID_HANDLE);
    };
    match session.hwnd(key) {
        Ok(hwnd) => session.close(hwnd, 0),
        Err(code) => set_last_error(code),
    }
}

pub(super) unsafe extern "win64" fn update(params: *mut u8, text: *mut u16) {
    let key = params as usize;
    let Some(session) = lookup(key) else {
        return set_last_error(err::ERROR_INVALID_HANDLE);
    };
    let hwnd = match session.hwnd(key) {
        Ok(h) => h,
        Err(code) => return set_last_error(code),
    };
    message::PostMessageW(hwnd, UPDATE, text as usize, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_signals_only_the_supplied_failure_event() {
        unsafe {
            use crate::kernel32::threads::{CreateEventW, WaitForSingleObject};
            let failed = CreateEventW(null_mut(), 0, 0, std::ptr::null());
            let mut record = [0u8; PARAM_SIZE + 1];
            record[17..25].copy_from_slice(&(failed as usize).to_le_bytes());
            let before = record;
            assert_eq!(
                show(null_mut(), record.as_mut_ptr().add(1)),
                err::ERROR_INVALID_HANDLE
            );
            assert_eq!(WaitForSingleObject(failed, 0), 0);
            assert_eq!(record, before);
            assert!(handles::close(failed));
        }
    }
}
