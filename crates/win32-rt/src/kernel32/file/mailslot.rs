//! Process-local mailslots, adapted from Wine 12.0-rc2
//! dlls/kernel32/sync.c, server/mailslot.c and dlls/kernel32/tests/mailslot.c.
//! Copyright 1998 Alexandre Julliard, 2003, 2005 Mike McCormack.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use std::sync::Weak;

const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;
const ERROR_BAD_NETPATH: u32 = 53;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_MESSAGE_EXCEEDS_MAX_SIZE: u32 = 4336;

struct Inbox {
    timeout: u32,
    messages: VecDeque<Vec<u8>>,
    readers: VecDeque<Request>,
    closed: bool,
    writers: usize,
    shared: bool,
}

struct Slot {
    name: String,
    max_size: u32,
    inbox: Mutex<Inbox>,
}

fn registry() -> &'static Mutex<HashMap<String, Weak<Slot>>> {
    static SLOTS: OnceLock<Mutex<HashMap<String, Weak<Slot>>>> = OnceLock::new();
    SLOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) struct MailHandle {
    slot: Arc<Slot>,
    reader: bool,
    handles: AtomicUsize,
    pub(super) completion: Arc<IoCompletionBinding>,
}

impl MailHandle {
    fn open(slot: Arc<Slot>, reader: bool, flags: u32) -> HANDLE {
        let endpoint = Self {
            slot,
            reader,
            handles: AtomicUsize::new(0),
            completion: Arc::new(IoCompletionBinding::new()),
        };
        handles::insert_with_flags(Arc::new(endpoint), flags)
    }
}

impl KObject for MailHandle {
    fn type_name(&self) -> &'static str {
        "File"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn waitable(&self) -> Option<&dyn handles::Waitable> {
        Some(self.completion.io_event.as_ref())
    }

    fn on_handle_open(&self) {
        self.handles.fetch_add(1, Ordering::Relaxed);
    }

    fn on_handle_close(&self) {
        if self.handles.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        if !self.reader {
            self.slot.inbox.lock().unwrap().writers -= 1;
            return;
        }
        // Outstanding reads hold an Arc. Close on the last actual handle,
        // wake those readers, and isolate any later reuse of this name.
        let mut slots = registry().lock().unwrap();
        if slots
            .get(&self.slot.name)
            .is_some_and(|slot| std::ptr::eq(slot.as_ptr(), self.slot.as_ref()))
        {
            slots.remove(&self.slot.name);
        }
        drop(slots);
        let mut inbox = self.slot.inbox.lock().unwrap();
        inbox.closed = true;
        inbox.messages.clear();
        let pending = std::mem::take(&mut inbox.readers);
        drop(inbox);
        for request in pending {
            request.finish(Err(ERROR_OPERATION_ABORTED));
        }
    }
}

// Return None only for paths outside the mailslot namespace. Invalid and
// remote mailslot names must not fall through to the guest disk mapper.
fn slot_name(name: &str, creating: bool) -> Option<Result<String, u32>> {
    if !name.starts_with(['\\', '/']) {
        return None;
    }
    let normalized = name.replace('/', "\\");
    let (computer, tail) = if let Some(tail) = normalized.strip_prefix(r"\??\") {
        (".", tail)
    } else {
        normalized.strip_prefix(r"\\")?.split_once('\\')?
    };
    let (device, rest) = tail.split_once('\\').unwrap_or((tail, ""));
    if !device.eq_ignore_ascii_case("mailslot") {
        return None;
    }
    if !matches!(computer, "." | "?")
        && (creating || !computer.eq_ignore_ascii_case(&crate::config::app_config().computer_name))
    {
        return Some(Err(ERROR_BAD_NETPATH));
    }
    if normalized.encode_utf16().count() >= 260 {
        return Some(Err(ERROR_FILENAME_EXCED_RANGE));
    }
    if rest.split('\\').any(|component| {
        matches!(component, "" | "." | "..")
            || component.contains(['*', '?', ':', '"', '<', '>', '|'])
    }) {
        return Some(Err(err::ERROR_INVALID_NAME));
    }
    Some(Ok(rest.to_lowercase()))
}

unsafe fn create(name: Option<String>, maximum: u32, timeout: u32, security: LPVOID) -> HANDLE {
    let Some(name) = name.filter(|name| !name.is_empty()) else {
        set_err(err::ERROR_PATH_NOT_FOUND);
        return INVALID_HANDLE_VALUE;
    };
    let name = match slot_name(&name, true).unwrap_or(Err(err::ERROR_INVALID_NAME)) {
        Ok(name) => name,
        Err(error) => {
            set_err(error);
            return INVALID_HANDLE_VALUE;
        }
    };
    let flags = sec_attr_inherit_flags(security);
    let slot = Arc::new(Slot {
        name,
        max_size: maximum,
        inbox: Mutex::new(Inbox {
            timeout,
            messages: VecDeque::new(),
            readers: VecDeque::new(),
            closed: false,
            writers: 0,
            shared: false,
        }),
    });
    {
        let mut slots = registry().lock().unwrap();
        if slots.get(&slot.name).and_then(Weak::upgrade).is_some() {
            set_err(err::ERROR_ALREADY_EXISTS);
            return INVALID_HANDLE_VALUE;
        }
        slots.insert(slot.name.clone(), Arc::downgrade(&slot));
    }
    MailHandle::open(slot, true, flags)
}

pub unsafe extern "win64" fn CreateMailslotW(
    name: LPCWSTR,
    maximum: u32,
    timeout: u32,
    security: LPVOID,
) -> HANDLE {
    create(from_wide_opt(name), maximum, timeout, security)
}

pub unsafe extern "win64" fn CreateMailslotA(
    name: LPCSTR,
    maximum: u32,
    timeout: u32,
    security: LPVOID,
) -> HANDLE {
    create(from_ansi_opt(name), maximum, timeout, security)
}

pub(super) fn open_writer(
    name: &str,
    access: u32,
    share: u32,
    disposition: u32,
    flags: u32,
) -> Option<Result<HANDLE, u32>> {
    let name = match slot_name(name, false)? {
        Ok(name) => name,
        Err(e) => return Some(Err(e)),
    };
    if disposition != OPEN_EXISTING {
        return Some(Err(err::ERROR_INVALID_PARAMETER));
    }
    let Some(slot) = registry()
        .lock()
        .unwrap()
        .get(&name)
        .and_then(Weak::upgrade)
    else {
        return Some(Err(err::ERROR_FILE_NOT_FOUND));
    };
    if access & (GENERIC_ALL | GENERIC_WRITE | FILE_WRITE_DATA) == 0 {
        return Some(Err(err::ERROR_ACCESS_DENIED));
    }
    {
        let mut inbox = slot.inbox.lock().unwrap();
        if inbox.closed {
            return Some(Err(err::ERROR_FILE_NOT_FOUND));
        }
        let shared = share & FILE_SHARE_WRITE != 0;
        if share & FILE_SHARE_READ == 0 || (inbox.writers != 0 && !(shared && inbox.shared)) {
            return Some(Err(err::ERROR_SHARING_VIOLATION));
        }
        inbox.writers += 1;
        inbox.shared = shared;
    }
    Some(Ok(MailHandle::open(slot, false, flags)))
}

fn reader(h: HANDLE) -> Option<Arc<MailHandle>> {
    let endpoint = handles::get_as::<MailHandle>(h)?;
    endpoint.reader.then_some(endpoint)
}

pub unsafe extern "win64" fn GetMailslotInfo(
    h: HANDLE,
    max: *mut u32,
    next: *mut u32,
    available: *mut u32,
    timeout: *mut u32,
) -> BOOL {
    let Some(handle) = reader(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let inbox = handle.slot.inbox.lock().unwrap();
    let size = inbox
        .messages
        .front()
        .map_or(u32::MAX, |msg| msg.len() as u32);
    let count = inbox.messages.len() as u32;
    let wait = inbox.timeout;
    drop(inbox);
    for (dst, value) in [
        (max, handle.slot.max_size),
        (next, size),
        (available, count),
        (timeout, wait),
    ] {
        if !dst.is_null() {
            dst.write_unaligned(value);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn SetMailslotInfo(h: HANDLE, timeout: u32) -> BOOL {
    let Some(handle) = reader(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    handle.slot.inbox.lock().unwrap().timeout = timeout;
    TRUE
}

// One shared sleeper serves all finite reads. A request owns neither
// the slot nor a thread. Infinite reads need no timer entry. Only the
// thread which removes a request from its inbox may complete it.
type Due = (Instant, usize);

#[derive(Default)]
struct Schedule {
    next: usize,
    running: bool,
    queue: BTreeMap<Due, Weak<Slot>>,
}

#[derive(Default)]
struct Clock {
    schedule: Mutex<Schedule>,
    changed: Condvar,
}

fn clock() -> &'static Clock {
    static CLOCK: OnceLock<Clock> = OnceLock::new();
    CLOCK.get_or_init(Default::default)
}

impl Clock {
    fn register(&'static self, slot: &Arc<Slot>, when: Instant) -> Result<Due, u32> {
        let mut state = self.schedule.lock().unwrap();
        if !state.running {
            std::thread::Builder::new()
                .name("mailslot-deadlines".to_owned())
                .spawn(move || self.run())
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            state.running = true;
        }
        let due = (when, state.next);
        state.next = state.next.wrapping_add(1);
        state.queue.insert(due, Arc::downgrade(slot));
        self.changed.notify_one();
        Ok(due)
    }

    fn remove(&self, due: Due) {
        if self.schedule.lock().unwrap().queue.remove(&due).is_some() {
            self.changed.notify_one();
        }
    }

    fn run(&self) {
        let mut state = self.schedule.lock().unwrap();
        loop {
            let Some((&due, _)) = state.queue.first_key_value() else {
                state.running = false;
                return;
            };
            let now = Instant::now();
            if due.0 > now {
                state = self.changed.wait_timeout(state, due.0 - now).unwrap().0;
                continue;
            }
            let entry = state.queue.remove(&due);
            // Registration can take the timer lock while holding the
            // inbox lock. Never take those locks in reverse order.
            drop(state);
            if let Some(slot) = entry.and_then(|s| s.upgrade()) {
                let mut inbox = slot.inbox.lock().unwrap();
                let expired = inbox
                    .readers
                    .iter()
                    .position(|r| r.due == Some(due))
                    .and_then(|index| inbox.readers.remove(index));
                drop(inbox);
                if let Some(request) = expired {
                    request.finish(Err(ERROR_SEM_TIMEOUT));
                }
            }
            state = self.schedule.lock().unwrap();
        }
    }
}

#[derive(Clone)]
struct Async {
    binding: Arc<IoCompletionBinding>,
    ov: usize,
    apc: Option<(Arc<ThreadObj>, crate::thread::IoCompletionRoutine)>,
}

impl Async {
    unsafe fn prepare(&self) {
        self.binding.io_event.reset();
        let ov = self.ov as *mut OVERLAPPED;
        if self.apc.is_none() {
            prepare_overlapped_pending(ov);
        } else {
            // ReadFileEx and WriteFileEx ignore hEvent.
            store_ov_internal_high(ov, 0);
            store_ov_internal(ov, STATUS_PENDING);
        }
    }

    unsafe fn finish(&self, result: Result<u32, u32>, synchronous: bool) {
        let (status, bytes) = match result {
            Ok(n) => (STATUS_SUCCESS, n),
            Err(ERROR_SEM_TIMEOUT) => (0xc000_00b5, 0),
            Err(err::ERROR_INSUFFICIENT_BUFFER) => (0xc000_0023, 0),
            Err(err::ERROR_NOACCESS) => (0xc000_0005, 0),
            Err(e) => (win32_to_ntstatus(e), 0),
        };
        let ov = self.ov as *mut OVERLAPPED;
        if let Some((caller, callback)) = &self.apc {
            store_ov_internal_high(ov, bytes as usize);
            store_ov_internal(ov, status);
            self.binding
                .io_event
                .set_with_context(crate::wait_trace::SignalContext::file_io(0));
            crate::thread::queue_io_completion_apc(
                caller,
                *callback,
                ntstatus_to_win32_local(status),
                bytes,
                self.ov,
            );
        } else {
            complete_overlapped_binding(
                Some(&self.binding),
                ov,
                status,
                bytes as usize,
                synchronous,
            );
        }
    }
}

enum Recipient {
    Blocking(std::sync::mpsc::SyncSender<Result<u32, u32>>),
    Async(Async),
}

struct Request {
    handle: usize,
    tid: u32,
    sync_id: u64,
    output: usize,
    capacity: u32,
    due: Option<Due>,
    pending: PendingIo,
    recipient: Recipient,
}

impl Request {
    fn finish(self, result: Result<u32, u32>) {
        if let Some(due) = self.due {
            clock().remove(due);
        }
        self.pending.finish();
        match self.recipient {
            Recipient::Blocking(sender) => {
                let _ = sender.send(result);
            }
            Recipient::Async(reply) => unsafe { reply.finish(result, false) },
        }
    }
}

pub(super) fn cancel(h: HANDLE, ov: Option<usize>, tid: Option<u32>) -> Option<bool> {
    let handle = handles::get_as::<MailHandle>(h)?;
    if !handle.reader {
        return Some(false);
    }
    let mut inbox = handle.slot.inbox.lock().unwrap();
    let mut cancelled = Vec::new();
    let mut index = 0;
    while index < inbox.readers.len() {
        let r = &inbox.readers[index];
        let matches = r.handle == h as usize
            && tid.is_none_or(|id| r.tid == id && matches!(r.recipient, Recipient::Async(_)))
            && ov.is_none_or(|p| matches!(&r.recipient, Recipient::Async(a) if a.ov == p));
        if matches {
            cancelled.push(inbox.readers.remove(index).unwrap());
        } else {
            index += 1;
        }
    }
    drop(inbox);
    let any = !cancelled.is_empty();
    for request in cancelled {
        request.finish(Err(ERROR_OPERATION_ABORTED));
    }
    Some(any)
}

unsafe fn receive(inbox: &mut Inbox, buf: LPVOID, capacity: u32) -> Result<u32, u32> {
    let message = inbox.messages.front().ok_or(ERROR_SEM_TIMEOUT)?;
    let n = message.len();
    if n > capacity as usize {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !guest_io_accessible(buf as usize, n, true) {
        return Err(err::ERROR_NOACCESS);
    }
    write_guest_io_bytes(buf.cast(), message).map_err(errno_to_win32)?;
    inbox.messages.pop_front();
    Ok(n as u32)
}

unsafe fn read_message(
    h: HANDLE,
    slot: &Arc<Slot>,
    buf: LPVOID,
    capacity: u32,
    reply: Option<&Async>,
) -> Result<Option<u32>, u32> {
    let mut inbox = slot.inbox.lock().unwrap();
    if inbox.closed {
        return Err(ERROR_OPERATION_ABORTED);
    }
    if !inbox.messages.is_empty() {
        return receive(&mut inbox, buf, capacity).map(Some);
    }
    let timeout = inbox.timeout;
    if timeout == 0 && reply.is_none() {
        return Err(ERROR_SEM_TIMEOUT);
    }
    if !guest_io_accessible(buf as usize, capacity as usize, true) {
        return Err(err::ERROR_NOACCESS);
    }
    inbox
        .readers
        .try_reserve(1)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let due = if timeout == INFINITE {
        None
    } else {
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout));
        Some(clock().register(slot, deadline)?)
    };
    let (recipient, wait, sync_id) = if let Some(reply) = reply {
        reply.prepare();
        (Recipient::Async(reply.clone()), None, 0)
    } else {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        (Recipient::Blocking(sender), Some(receiver), pending::next_sync_id())
    };
    let _sync_guard = if sync_id != 0 {
        let slot_clone = Arc::clone(slot);
        Some(pending::register_sync_io(
            None,
            Arc::new(move || {
                let cancelled = {
                    let mut inbox = slot_clone.inbox.lock().unwrap();
                    inbox
                        .readers
                        .iter()
                        .position(|r| r.sync_id == sync_id)
                        .map(|i| inbox.readers.remove(i).unwrap())
                };
                if let Some(request) = cancelled {
                    request.finish(Err(ERROR_OPERATION_ABORTED));
                    true
                } else {
                    false
                }
            }),
        ))
    } else {
        None
    };
    inbox.readers.push_back(Request {
        handle: h as usize,
        tid: teb::thread_id(),
        sync_id,
        output: buf as usize,
        capacity,
        due,
        pending: PendingIo::begin(),
        recipient,
    });
    drop(inbox);
    match wait {
        Some(receiver) => receiver
            .recv()
            .unwrap_or(Err(ERROR_OPERATION_ABORTED))
            .map(Some),
        None => Ok(None),
    }
}

unsafe fn write_message(slot: &Slot, buf: LPCVOID, size: u32) -> Result<u32, u32> {
    if slot.max_size != 0 && size > slot.max_size {
        return Err(ERROR_MESSAGE_EXCEEDS_MAX_SIZE);
    }
    if !guest_io_accessible(buf as usize, size as usize, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size as usize)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    bytes.resize(size as usize, 0);
    read_guest_io_bytes(buf.cast(), &mut bytes).map_err(errno_to_win32)?;
    let mut inbox = slot.inbox.lock().unwrap();
    if inbox.closed {
        return Err(err::ERROR_BROKEN_PIPE);
    }
    if inbox.messages.len() == u32::MAX as usize {
        return Err(err::ERROR_NOT_ENOUGH_QUOTA);
    }
    inbox
        .messages
        .try_reserve(1)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut replies = Vec::new();
    replies
        .try_reserve(inbox.readers.len())
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    inbox.messages.push_back(bytes);
    // As in server/mailslot.c, an undersized read fails without removing
    // the message. Offer it to the next queued reader, in issue order.
    while !inbox.messages.is_empty() {
        let Some(request) = inbox.readers.pop_front() else {
            break;
        };
        let result = if request.due.is_some_and(|(when, _)| when <= Instant::now()) {
            Err(ERROR_SEM_TIMEOUT)
        } else {
            receive(&mut inbox, request.output as LPVOID, request.capacity)
        };
        replies.push((request, result));
    }
    drop(inbox);
    for (request, result) in replies {
        request.finish(result);
    }
    Ok(size)
}

pub(super) unsafe fn transfer(
    h: HANDLE,
    read: bool,
    buffer: LPVOID,
    length: u32,
    count: *mut u32,
    ov: *mut OVERLAPPED,
    callback: Option<crate::thread::IoCompletionRoutine>,
) -> BOOL {
    let Some(handle) = handles::get_as::<MailHandle>(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if handle.reader != read {
        set_err(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    if buffer.is_null() && length > 0 || (count.is_null() && ov.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !ov.is_null()
        && crate::kernel32::memory::inaccessible(
            ov as usize,
            std::mem::size_of::<OVERLAPPED>(),
            true,
        )
        .is_some()
    {
        set_err(err::ERROR_NOACCESS);
        return FALSE;
    }
    if callback.is_some() && handle.completion.has_sink() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let reply = (!ov.is_null()).then(|| Async {
        binding: Arc::clone(&handle.completion),
        ov: ov as usize,
        apc: callback.map(|cb| (crate::thread::ensure_current_thread_object(), cb)),
    });
    let result = if read {
        read_message(h, &handle.slot, buffer, length, reply.as_ref())
    } else {
        write_message(&handle.slot, buffer, length).map(Some)
    };
    match result {
        Ok(None) if callback.is_some() => TRUE,
        Ok(None) => {
            set_err(err::ERROR_IO_PENDING);
            FALSE
        }
        Ok(Some(n)) => {
            if !count.is_null() {
                count.write_unaligned(n);
            }
            if let Some(reply) = reply {
                reply.finish(Ok(n), true);
            }
            TRUE
        }
        Err(e) => {
            set_err(e);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn open(name: *const u8, share: u32) -> HANDLE {
        CreateFileA(
            name,
            GENERIC_WRITE,
            share,
            null_mut(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    }

    #[test]
    fn mailslot_preserves_messages_and_handles_short_reads_and_empty_messages() {
        let name = b"\\\\.\\mailslot\\port-queue\\test\0".as_ptr();
        let wide = to_wide_z(r"\\.\MAILSLOT\PORT-QUEUE\Test");
        let create: unsafe extern "win64" fn(LPCWSTR, u32, u32, LPVOID) -> HANDLE = CreateMailslotW;
        assert_eq!(
            crate::lookup("kernel32.dll", "CreateMailslotW"),
            Some(create as *const ())
        );
        unsafe {
            assert_eq!(open(name, 3), INVALID_HANDLE_VALUE);
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(
                CreateMailslotA(null(), 0, 0, null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_PATH_NOT_FOUND);
            assert_eq!(
                CreateMailslotA(b"local.txt\0".as_ptr(), 0, 0, null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_NAME);
            assert_eq!(
                CreateMailslotA(
                    b"\\\\elsewhere\\mailslot\\test\0".as_ptr(),
                    0,
                    0,
                    null_mut()
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), ERROR_BAD_NETPATH);
            assert_eq!(
                open(b"\\\\.\\mailslot\\..\\a\0".as_ptr(), 3),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_NAME);

            let reader = create(wide.as_ptr(), 4, 0, null_mut());
            assert_ne!(reader, INVALID_HANDLE_VALUE);
            assert_eq!(
                CreateMailslotA(name, 4, 0, null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(open(name, 0), INVALID_HANDLE_VALUE);
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            let writer = open(name, 3);
            let other = open(name, 3);
            assert_ne!(writer, INVALID_HANDLE_VALUE);
            assert_ne!(other, INVALID_HANDLE_VALUE);
            assert_eq!(open(name, 1), INVALID_HANDLE_VALUE);
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            let mut out = [0xabu8; 18];
            let info = out.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                GetMailslotInfo(reader, info, info.add(1), info.add(2), info.add(3)),
                TRUE
            );
            assert_eq!(
                (
                    info.read_unaligned(),
                    info.add(1).read_unaligned(),
                    info.add(2).read_unaligned(),
                    info.add(3).read_unaligned()
                ),
                (4, u32::MAX, 0, 0)
            );
            assert_eq!(SetMailslotInfo(writer, 7), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            let mut bytes = [0xadu8; 8];
            let dst = bytes.as_mut_ptr().cast();
            assert_eq!(ReadFile(reader, dst, 0, info, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_SEM_TIMEOUT);
            assert_eq!(info.read_unaligned(), 0);
            assert_eq!(
                WriteFile(reader, b"bad".as_ptr().cast(), 3, info, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(ReadFile(writer, dst, 8, info, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                WriteFile(writer, b"large".as_ptr().cast(), 5, info, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_MESSAGE_EXCEEDS_MAX_SIZE);
            assert_eq!(
                WriteFile(writer, b"one".as_ptr().cast(), 3, info, null_mut()),
                TRUE
            );
            assert_eq!(
                WriteFile(other, b"two!".as_ptr().cast(), 4, info, null_mut()),
                TRUE
            );
            assert_eq!(WriteFile(other, null(), 0, info, null_mut()), TRUE);
            assert_eq!(ReadFile(reader, dst, 2, info, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(bytes, [0xad; 8]);
            for (expected, remaining) in [(&b"one"[..], 3), (&b"two!"[..], 2), (&b""[..], 1)] {
                assert_eq!(
                    GetMailslotInfo(reader, null_mut(), info, info.add(1), null_mut()),
                    TRUE
                );
                assert_eq!(
                    (info.read_unaligned(), info.add(1).read_unaligned()),
                    (expected.len() as u32, remaining)
                );
                assert_eq!(ReadFile(reader, dst, 8, info, null_mut()), TRUE);
                assert_eq!(info.read_unaligned(), expected.len() as u32);
                assert_eq!(&bytes[..expected.len()], expected);
            }
            assert_eq!((out[0], out[17]), (0xab, 0xab));

            let duplicate = handles::duplicate(reader).unwrap();
            assert!(handles::close(reader));
            assert_eq!(SetMailslotInfo(duplicate, INFINITE), TRUE);
            assert_eq!(
                GetMailslotInfo(duplicate, null_mut(), info, info.add(1), info.add(2)),
                TRUE
            );
            assert_eq!(
                (
                    info.read_unaligned(),
                    info.add(1).read_unaligned(),
                    info.add(2).read_unaligned()
                ),
                (u32::MAX, 0, INFINITE)
            );
            assert!(handles::close(duplicate));
            let fresh = CreateMailslotA(name, 0, 0, null_mut());
            assert_ne!(fresh, INVALID_HANDLE_VALUE);
            assert_eq!(
                WriteFile(writer, b"x".as_ptr().cast(), 1, info, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_BROKEN_PIPE);
            assert_eq!(ReadFile(fresh, dst, 8, info, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_SEM_TIMEOUT);
            for h in [fresh, writer, other] {
                assert!(handles::close(h));
            }
        }
    }

    #[test]
    fn pending_reads_complete_in_order_with_short_buffer_and_timeout() {
        let name = b"\\\\.\\mailslot\\port-pending-slot\0".as_ptr();
        unsafe {
            let reader = CreateMailslotA(name, 16, INFINITE, null_mut());
            let writer = open(name, 1);
            assert_ne!(reader, INVALID_HANDLE_VALUE);
            assert_ne!(writer, INVALID_HANDLE_VALUE);
            let port = CreateIoCompletionPort(reader, null_mut(), 42, 1);
            assert!(!port.is_null());
            let tid = teb::thread_id();
            let mut a: OVERLAPPED = std::mem::zeroed();
            let mut b: OVERLAPPED = std::mem::zeroed();
            let mut small = [0xabu8; 2];
            let mut big = [0xcdu8; 8];
            let mut n = u32::MAX;
            assert_eq!(
                ReadFile(reader, small.as_mut_ptr().cast(), 2, &mut n, &mut a),
                FALSE
            );
            assert_eq!((teb::last_error(), n), (err::ERROR_IO_PENDING, 0));
            assert_eq!(
                ReadFile(reader, big.as_mut_ptr().cast(), 8, null_mut(), &mut b),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert!(thread_io_pending(tid));
            assert_eq!(
                WriteFile(writer, b"abcd".as_ptr().cast(), 4, &mut n, null_mut()),
                TRUE
            );
            assert_eq!(n, 4);
            assert!(!thread_io_pending(tid));
            let mut key = 0;
            let mut actual = null_mut();
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut n, &mut key, &mut actual, 1000),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!((n, key, actual), (0, 42, &mut a as *mut OVERLAPPED));
            assert_eq!(small, [0xab; 2]);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut n, &mut key, &mut actual, 1000),
                TRUE
            );
            assert_eq!((n, key, actual), (4, 42, &mut b as *mut OVERLAPPED));
            assert_eq!(&big[..5], b"abcd\xcd");
            assert_eq!(SetMailslotInfo(reader, 12), TRUE);
            let start = Instant::now();
            assert_eq!(
                ReadFile(reader, small.as_mut_ptr().cast(), 2, &mut n, &mut a),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            // A later timeout update applies to future reads.
            assert_eq!(SetMailslotInfo(reader, INFINITE), TRUE);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut n, &mut key, &mut actual, 2000),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_SEM_TIMEOUT);
            assert_eq!((n, key, actual), (0, 42, &mut a as *mut OVERLAPPED));
            assert!(start.elapsed() >= Duration::from_millis(10));
            assert_eq!(
                GetOverlappedResultEx(reader, &mut a, &mut n, 0, FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_SEM_TIMEOUT);
            assert!(!thread_io_pending(tid));
            for h in [writer, reader, port] {
                assert!(handles::close(h));
            }
        }
    }

    #[test]
    fn cancellation_and_duplicate_close_only_remove_the_matching_reads() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
        let name = b"\\\\.\\mailslot\\port-slot-cancel\0".as_ptr();
        unsafe {
            let reader = CreateMailslotA(name, 0, INFINITE, null_mut());
            assert_ne!(reader, INVALID_HANDLE_VALUE);
            let other = handles::duplicate(reader).unwrap();
            let event = CreateEventW(null_mut(), TRUE, TRUE, null());
            assert!(!event.is_null());
            let mut a: OVERLAPPED = std::mem::zeroed();
            a.h_event = event;
            let mut b: OVERLAPPED = std::mem::zeroed();
            let mut buf = [0xadu8; 4];
            let mut n = 0;
            assert_eq!(
                ReadFile(reader, buf.as_mut_ptr().cast(), 2, &mut n, &mut a),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(
                ReadFile(other, buf.as_mut_ptr().add(2).cast(), 2, &mut n, &mut b),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(CancelIoEx(reader, &mut b), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);
            assert_eq!(CancelIoEx(reader, &mut a), TRUE);
            assert_eq!(WaitForSingleObject(event, 1000), WAIT_OBJECT_0);
            assert_eq!(GetOverlappedResult(reader, &mut a, &mut n, FALSE), FALSE);
            assert_eq!((teb::last_error(), n), (ERROR_OPERATION_ABORTED, 0));
            assert_eq!(load_ov_internal(&mut b), STATUS_PENDING);
            assert_eq!(CloseHandle(other), TRUE);
            assert_eq!(load_ov_internal(&mut b), STATUS_CANCELLED);
            assert_eq!(
                ReadFile(reader, buf.as_mut_ptr().cast(), 4, &mut n, &mut a),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            // Closing the last handle through the handle table still
            // wakes the outstanding reader, without CloseHandle's hook.
            assert!(handles::close(reader));
            assert_eq!(WaitForSingleObject(event, 1000), WAIT_OBJECT_0);
            assert_eq!(load_ov_internal(&mut a), STATUS_CANCELLED);
            assert_eq!(buf, [0xad; 4]);
            assert!(handles::close(event));
        }
    }

    #[test]
    fn mailslot_apcs_ignore_hevent_and_run_on_the_issuing_thread() {
        use crate::kernel32::threads::{CreateEventW, WaitForSingleObject};
        use crate::kernel32::time::SleepEx;
        static RESULT: Mutex<Vec<(u32, u32, u32, usize)>> = Mutex::new(Vec::new());
        unsafe extern "win64" fn callback(error: u32, bytes: u32, ov: usize) {
            RESULT
                .lock()
                .unwrap()
                .push((teb::thread_id(), error, bytes, ov));
        }
        let name = b"\\\\.\\mailslot\\port-slot-apc\0".as_ptr();
        unsafe {
            let tid = teb::thread_id();
            let reader = CreateMailslotA(name, 0, INFINITE, null_mut());
            let writer = open(name, 1);
            assert_ne!(reader, INVALID_HANDLE_VALUE);
            assert_ne!(writer, INVALID_HANDLE_VALUE);
            let event = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!event.is_null());
            let mut a: OVERLAPPED = std::mem::zeroed();
            a.h_event = event;
            let mut b: OVERLAPPED = std::mem::zeroed();
            b.h_event = event;
            let mut data = [0u8; 4];
            let addr_a = &mut a as *mut OVERLAPPED as usize;
            let addr_b = &mut b as *mut OVERLAPPED as usize;
            RESULT.lock().unwrap().clear();
            assert_eq!(
                ReadFileEx(reader, data.as_mut_ptr().cast(), 4, &mut a, Some(callback)),
                TRUE
            );
            assert_eq!(
                WriteFileEx(writer, b"read".as_ptr().cast(), 4, &mut b, Some(callback)),
                TRUE
            );
            assert!(RESULT.lock().unwrap().is_empty());
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(SleepEx(1000, TRUE), WAIT_IO_COMPLETION);
            if RESULT.lock().unwrap().len() < 2 {
                assert_eq!(SleepEx(1000, TRUE), WAIT_IO_COMPLETION);
            }
            assert_eq!(
                &*RESULT.lock().unwrap(),
                &[(tid, 0, 4, addr_a), (tid, 0, 4, addr_b)]
            );
            assert_eq!(&data, b"read");
            assert_eq!(
                ReadFileEx(reader, data.as_mut_ptr().cast(), 4, &mut a, Some(callback)),
                TRUE
            );
            assert_eq!(CancelIo(reader), TRUE);
            assert_eq!(SleepEx(1000, TRUE), WAIT_IO_COMPLETION);
            assert_eq!(
                RESULT.lock().unwrap().last().copied(),
                Some((tid, ERROR_OPERATION_ABORTED, 0, addr_a))
            );
            for h in [writer, reader, event] {
                assert!(handles::close(h));
            }
        }
    }

    #[test]
    fn mailslot_finite_wait_and_writer_notification() {
        let name = b"\\\\.\\mailslot\\port-slot-timeout\0".as_ptr();
        unsafe {
            let h = CreateMailslotA(name, 0, 5, null_mut());
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let mut n = 0;
            let mut buf = [0u8; 3];
            let before = Instant::now();
            assert_eq!(
                ReadFile(h, buf.as_mut_ptr().cast(), 3, &mut n, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_SEM_TIMEOUT);
            assert!(before.elapsed() >= Duration::from_millis(4));
            assert_eq!(SetMailslotInfo(h, 3000), TRUE);
            let writer = open(name, 1);
            assert_ne!(writer, INVALID_HANDLE_VALUE);
            let raw = writer as usize;
            let worker = std::thread::spawn(move || {
                let mut count = 0;
                assert_eq!(
                    WriteFile(
                        raw as HANDLE,
                        b"msg".as_ptr().cast(),
                        3,
                        &mut count,
                        null_mut()
                    ),
                    TRUE
                );
                assert_eq!(count, 3);
            });
            assert_eq!(
                ReadFile(h, buf.as_mut_ptr().cast(), 3, &mut n, null_mut()),
                TRUE
            );
            assert_eq!(&buf, b"msg");
            worker.join().unwrap();
            assert!(handles::close(writer));
            assert!(handles::close(h));
        }
    }
}
