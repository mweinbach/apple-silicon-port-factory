//! Local named-pipe connection attributes, modes and one-shot transactions.
//! Adapted from Wine 12.0-rc2 dlls/{kernel32,kernelbase}/sync.c and
//! include/winbase.h. Copyright 1998 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

pub(super) const NOWAIT: u32 = 1;
pub(super) const READ_MESSAGE: u32 = 2;
pub(super) const TYPE_MESSAGE: u32 = 4;
pub(super) const ERROR_NO_DATA: u32 = 232;
pub(super) const ERROR_FILENAME_EXCED_RANGE: u32 = 206;

pub(super) struct Instance {
    pub(super) name: Option<String>,
    pub(super) direction: u32,
    pub(super) pipe_type: u32,
    pub(super) maximum: u32,
    pub(super) out_size: u32,
    pub(super) in_size: u32,
    pub(super) server_pid: u32,
}

impl Instance {
    pub(super) fn allow_client(&self, access: u32) -> bool {
        let read = access & (GENERIC_READ | GENERIC_ALL | FILE_READ_DATA) != 0;
        let write =
            access & (GENERIC_WRITE | GENERIC_ALL | FILE_WRITE_DATA | FILE_APPEND_DATA) != 0;
        (!read || self.direction & 2 != 0) && (!write || self.direction & 1 != 0)
    }

    fn live_instances(&self) -> u32 {
        let Some(name) = &self.name else {
            return 1;
        };
        let entry = named_pipe_registry().lock().unwrap().get(name).cloned();
        let Some(entry) = entry else {
            return 0;
        };
        let servers = entry.servers.lock().unwrap();
        // An old client may outlive the last server of this name. Never
        // let a newly-created, unrelated pipe supply that client's count.
        if servers
            .iter()
            .any(|s| std::ptr::eq(self, s.instance.as_ref()))
        {
            servers.len() as u32
        } else {
            0
        }
    }
}

// The identities outlive peer close, but an explicit DisconnectNamedPipe
// detaches this client, even if the server immediately accepts another one.
// Keep this token independent of PipeConn so a stale client cannot pin a
// server fd, and never keep the server registry alive through a client.
pub(super) struct Connection {
    instance: Arc<Instance>,
    messages: Option<[messages::Direction; 2]>,
    client_pid: u32,
    pub(super) detached: AtomicBool,
    pub(super) client_closed: AtomicBool,
}

impl Connection {
    pub(super) fn new(instance: Arc<Instance>) -> Arc<Self> {
        Arc::new(Self {
            messages: (instance.pipe_type == TYPE_MESSAGE).then(Default::default),
            instance,
            client_pid: std::process::id(),
            detached: AtomicBool::new(false),
            client_closed: AtomicBool::new(false),
        })
    }
}

enum Side {
    Server(Arc<Instance>),
    Client(Arc<Connection>),
}

pub(super) struct Endpoint {
    side: Side,
    mode: AtomicU8,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Side::Client(client) = &self.side {
            client.client_closed.store(true, Ordering::Release);
        }
    }
}

impl Endpoint {
    pub(super) fn server(instance: Arc<Instance>, mode: u32) -> Box<Self> {
        Box::new(Self {
            side: Side::Server(instance),
            mode: AtomicU8::new((mode & (NOWAIT | READ_MESSAGE)) as u8),
        })
    }

    pub(super) fn client(peer: Arc<Connection>) -> Box<Self> {
        Box::new(Self {
            side: Side::Client(peer),
            mode: AtomicU8::new(0),
        })
    }

    pub(super) fn anonymous_pair(size: u32) -> (Box<Self>, Box<Self>) {
        let instance = Arc::new(Instance {
            name: None,
            direction: 1,
            pipe_type: 0,
            maximum: 1,
            out_size: size,
            in_size: size,
            server_pid: std::process::id(),
        });
        let peer = Connection::new(Arc::clone(&instance));
        (Self::server(instance, 0), Self::client(peer))
    }

    fn instance(&self) -> &Instance {
        match &self.side {
            Side::Server(instance) => instance,
            Side::Client(client) => &client.instance,
        }
    }

    fn mode(&self) -> u32 {
        u32::from(self.mode.load(Ordering::Acquire))
    }

    fn pid(&self, file: &FileObj, client: bool) -> Result<u32, u32> {
        if !client {
            return Ok(self.instance().server_pid);
        }
        match &self.side {
            Side::Client(peer) => Ok(peer.client_pid),
            Side::Server(instance) if instance.name.is_none() => Ok(instance.server_pid),
            Side::Server(_) => {
                let server = file
                    .named_pipe_server
                    .as_ref()
                    .ok_or(err::ERROR_INVALID_HANDLE)?;
                let conn = server.io_conn().map_err(|_| err::ERROR_NOT_FOUND)?;
                Ok(conn.peer.client_pid)
            }
        }
    }
}

impl FileObj {
    pub(super) fn permit_pipe_operation(&self, read: bool) -> bool {
        if self.pipe_endpoint.is_none() {
            return true;
        }
        let access = if read {
            GENERIC_READ | FILE_READ_DATA
        } else {
            GENERIC_WRITE | FILE_WRITE_DATA | FILE_APPEND_DATA
        };
        self.access & (access | GENERIC_ALL) != 0
    }

    pub(super) fn message_pipe(&self) -> bool {
        self.pipe_endpoint
            .as_ref()
            .is_some_and(|e| e.instance().pipe_type == TYPE_MESSAGE)
    }

    pub(super) fn reads_messages(&self) -> bool {
        self.pipe_endpoint
            .as_ref()
            .is_some_and(|e| e.mode() & READ_MESSAGE != 0)
    }

    pub(super) fn messages<'a>(
        &'a self,
        connection: Option<&'a PipeConn>,
        reading: bool,
    ) -> Option<&'a messages::Direction> {
        let (connection, server) = match &self.pipe_endpoint.as_ref()?.side {
            Side::Server(_) => (&connection?.peer, true),
            Side::Client(peer) => (peer, false),
        };
        Some(&connection.messages.as_ref()?[usize::from(server == reading)])
    }

    pub(super) fn pipe_nowait(&self) -> bool {
        self.pipe_endpoint
            .as_ref()
            .is_some_and(|endpoint| endpoint.mode() & NOWAIT != 0)
    }
}

fn with_endpoint(h: HANDLE, op: impl FnOnce(&FileObj, &Endpoint) -> Result<(), u32>) -> BOOL {
    let Some(file) = get_file(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(endpoint) = &file.pipe_endpoint else {
        set_err(if file.kind == FileKind::Pipe {
            err::ERROR_NOT_SUPPORTED
        } else {
            err::ERROR_INVALID_HANDLE
        });
        return FALSE;
    };
    if matches!(&endpoint.side, Side::Client(peer) if peer.detached.load(Ordering::Acquire)) {
        set_err(ERROR_PIPE_NOT_CONNECTED);
        return FALSE;
    }
    match op(&file, endpoint) {
        Ok(()) => TRUE,
        Err(code) => {
            set_err(code);
            FALSE
        }
    }
}

unsafe fn pipe_id(h: HANDLE, out: *mut u32, client: bool, session: bool) -> BOOL {
    with_endpoint(h, |file, endpoint| {
        if out.is_null() {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let pid = endpoint.pid(file, client)?;
        let mut id = pid;
        if session && crate::kernel32::process::ProcessIdToSessionId(pid, &mut id) == FALSE {
            return Err(teb::last_error());
        }
        out.write_unaligned(id);
        Ok(())
    })
}

pub unsafe extern "win64" fn GetNamedPipeClientProcessId(h: HANDLE, pid: *mut u32) -> BOOL {
    pipe_id(h, pid, true, false)
}
pub unsafe extern "win64" fn GetNamedPipeServerProcessId(h: HANDLE, pid: *mut u32) -> BOOL {
    pipe_id(h, pid, false, false)
}
pub unsafe extern "win64" fn GetNamedPipeClientSessionId(h: HANDLE, id: *mut u32) -> BOOL {
    pipe_id(h, id, true, true)
}
pub unsafe extern "win64" fn GetNamedPipeServerSessionId(h: HANDLE, id: *mut u32) -> BOOL {
    pipe_id(h, id, false, true)
}

unsafe fn client_computer(h: HANDLE, name: LPVOID, cap: u32, wide: bool) -> BOOL {
    with_endpoint(h, |file, endpoint| {
        if !matches!(endpoint.side, Side::Server(_)) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        endpoint.pid(file, true)?;
        let mut size = cap;
        // This registry only accepts local clients. Use the same configured
        // guest computer name as GetComputerName, never the Mac's hostname.
        let ok = if wide {
            crate::kernel32::sysinfo::GetComputerNameW(name.cast(), &mut size)
        } else {
            crate::kernel32::sysinfo::GetComputerNameA(name.cast(), &mut size)
        };
        if ok == FALSE {
            Err(teb::last_error())
        } else {
            Ok(())
        }
    })
}

pub unsafe extern "win64" fn GetNamedPipeClientComputerNameW(
    h: HANDLE,
    name: LPWSTR,
    cap: u32,
) -> BOOL {
    client_computer(h, name.cast(), cap, true)
}
pub unsafe extern "win64" fn GetNamedPipeClientComputerNameA(
    h: HANDLE,
    name: LPSTR,
    cap: u32,
) -> BOOL {
    client_computer(h, name.cast(), cap, false)
}

unsafe fn handle_state(
    h: HANDLE,
    state: *mut u32,
    instances: *mut u32,
    max_count: *mut u32,
    timeout: *mut u32,
    user: LPVOID,
) -> BOOL {
    with_endpoint(h, |_, endpoint| {
        // Collection parameters are remote-client-only. There is no remote
        // username or impersonation token attached to a local connection.
        if !max_count.is_null() || !timeout.is_null() || !user.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if !state.is_null() {
            state.write_unaligned(endpoint.mode());
        }
        if !instances.is_null() {
            instances.write_unaligned(endpoint.instance().live_instances());
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn GetNamedPipeHandleStateW(
    h: HANDLE,
    state: *mut u32,
    instances: *mut u32,
    max_count: *mut u32,
    timeout: *mut u32,
    user: LPWSTR,
    _cap: u32,
) -> BOOL {
    handle_state(h, state, instances, max_count, timeout, user.cast())
}

pub unsafe extern "win64" fn GetNamedPipeHandleStateA(
    h: HANDLE,
    state: *mut u32,
    instances: *mut u32,
    max_count: *mut u32,
    timeout: *mut u32,
    user: LPSTR,
    _cap: u32,
) -> BOOL {
    handle_state(h, state, instances, max_count, timeout, user.cast())
}

pub(super) unsafe fn set_state(
    h: HANDLE,
    mode: *const u32,
    max_count: *const u32,
    timeout: *const u32,
) -> BOOL {
    with_endpoint(h, |_, endpoint| {
        if !max_count.is_null() || !timeout.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if !mode.is_null() {
            let mode = mode.read_unaligned();
            if mode & !(READ_MESSAGE | NOWAIT) != 0
                || (mode & READ_MESSAGE != 0 && endpoint.instance().pipe_type != TYPE_MESSAGE)
            {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            endpoint.mode.store(mode as u8, Ordering::Release);
        }
        Ok(())
    })
}

pub(super) unsafe fn info(
    h: HANDLE,
    flags: *mut u32,
    out_size: *mut u32,
    in_size: *mut u32,
    max: *mut u32,
) -> BOOL {
    with_endpoint(h, |_, endpoint| {
        let data = endpoint.instance();
        let server = u32::from(matches!(endpoint.side, Side::Server(_)));
        for (dst, value) in [
            (flags, data.pipe_type | server),
            (out_size, data.out_size),
            (in_size, data.in_size),
            (max, data.maximum),
        ] {
            if !dst.is_null() {
                dst.write_unaligned(value);
            }
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn WaitNamedPipeA(name: LPCSTR, timeout: u32) -> BOOL {
    if name.is_null() {
        set_err(err::ERROR_INVALID_NAME);
        return FALSE;
    }
    let wide = to_wide_z(&from_ansi(name));
    if wide.len() > 260 {
        set_err(ERROR_FILENAME_EXCED_RANGE);
        return FALSE;
    }
    WaitNamedPipeW(wide.as_ptr(), timeout)
}

pub unsafe extern "win64" fn CallNamedPipeW(
    name: LPCWSTR,
    input: LPCVOID,
    in_size: u32,
    output: LPVOID,
    out_size: u32,
    count: *mut u32,
    timeout: u32,
) -> BOOL {
    if count.is_null() || (in_size != 0 && input.is_null()) || (out_size != 0 && output.is_null()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let original = from_wide(name);
    let Some(norm) = normalize_pipe_name(&original) else {
        // Never let an ordinary disk path reach a read/write CreateFile.
        set_err(err::ERROR_INVALID_NAME);
        return FALSE;
    };
    let open = || connect_named_pipe_client(&norm, &original, GENERIC_READ | GENERIC_WRITE, 0, 0);
    let mut result = open();
    if matches!(result, Err(ERROR_PIPE_BUSY)) {
        if WaitNamedPipeW(name, timeout) == FALSE {
            return FALSE;
        }
        result = open();
    }
    let pipe = match result {
        Ok(pipe) => pipe,
        Err(e) => {
            set_err(e);
            return FALSE;
        }
    };
    let mut ok = SetNamedPipeHandleState(pipe, &READ_MESSAGE, std::ptr::null(), std::ptr::null());
    if ok != FALSE {
        ok = TransactNamedPipe(
            pipe,
            input,
            in_size,
            output,
            out_size,
            count,
            std::ptr::null_mut(),
        );
    }
    let last = teb::last_error();
    handles::close(pipe);
    set_err(last);
    ok
}

pub unsafe extern "win64" fn CallNamedPipeA(
    name: LPCSTR,
    input: LPCVOID,
    in_size: u32,
    output: LPVOID,
    out_size: u32,
    count: *mut u32,
    timeout: u32,
) -> BOOL {
    let name = to_wide_z(&from_ansi(name));
    CallNamedPipeW(
        name.as_ptr(),
        input,
        in_size,
        output,
        out_size,
        count,
        timeout,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    struct Pipe(HANDLE);
    impl Drop for Pipe {
        fn drop(&mut self) {
            handles::close(self.0);
        }
    }

    unsafe fn server(name: *const u8, mode: u32, maximum: u32) -> Pipe {
        let h = CreateNamedPipeA(name, 3, mode, maximum, 512, 1024, 5, null_mut());
        assert_ne!(h, INVALID_HANDLE_VALUE);
        Pipe(h)
    }

    unsafe fn client(name: *const u8) -> Pipe {
        let h = CreateFileA(
            name,
            GENERIC_READ | GENERIC_WRITE,
            0,
            null_mut(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE);
        Pipe(h)
    }

    #[test]
    fn named_pipe_attributes_track_instance_count_and_detachment() {
        let name = b"\\\\.\\pipe\\port-local-attributes\0".as_ptr();
        let get: unsafe extern "win64" fn(HANDLE, *mut u32) -> BOOL = GetNamedPipeClientProcessId;
        assert_eq!(
            crate::lookup("kernel32.dll", "GetNamedPipeClientProcessId"),
            Some(get as *const ())
        );
        let mut storage = [0xabu8; 18];
        unsafe {
            let p = storage.as_mut_ptr().add(1).cast::<u32>();
            let server1 = server(name, TYPE_MESSAGE | READ_MESSAGE, 2);
            let h = server1.0;
            assert_eq!(get(h, p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);
            assert_eq!(p.read_unaligned(), 0xabab_abab);
            assert_eq!(GetNamedPipeServerProcessId(h, p), TRUE);
            assert_eq!(p.read_unaligned(), std::process::id());
            assert_eq!(GetNamedPipeInfo(h, p, p.add(1), p.add(2), p.add(3)), TRUE);
            assert_eq!(
                (
                    p.read_unaligned(),
                    p.add(1).read_unaligned(),
                    p.add(2).read_unaligned(),
                    p.add(3).read_unaligned()
                ),
                (5, 512, 1024, 2)
            );
            let second = server(name, TYPE_MESSAGE, 2);
            assert_eq!(
                CreateNamedPipeA(name, 3, 0, 3, 0, 0, 0, null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), ERROR_PIPE_BUSY);
            assert_eq!(
                GetNamedPipeHandleStateA(h, p, p.add(1), null_mut(), null_mut(), null_mut(), 0),
                TRUE
            );
            assert_eq!(
                (p.read_unaligned(), p.add(1).read_unaligned()),
                (READ_MESSAGE, 2)
            );
            drop(second);
            assert_eq!(WaitNamedPipeA(name, 1), TRUE);
            let active = client(name);
            let c = active.0;
            assert_eq!(WaitNamedPipeA(name, 0), FALSE);
            assert_eq!(teb::last_error(), ERROR_SEM_TIMEOUT);
            assert_eq!(
                GetNamedPipeHandleStateW(c, p, p.add(1), null_mut(), null_mut(), null_mut(), 0),
                TRUE
            );
            assert_eq!((p.read_unaligned(), p.add(1).read_unaligned()), (0, 1));
            p.write_unaligned(READ_MESSAGE);
            assert_eq!(SetNamedPipeHandleState(c, p, null(), null()), TRUE);
            assert_eq!(
                GetNamedPipeHandleStateW(
                    c,
                    p.add(1),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0
                ),
                TRUE
            );
            assert_eq!(p.add(1).read_unaligned(), READ_MESSAGE);
            assert_eq!(
                GetNamedPipeHandleStateW(c, p, null_mut(), p.add(1), null_mut(), null_mut(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut session = 0;
            assert_eq!(
                crate::kernel32::process::ProcessIdToSessionId(std::process::id(), &mut session),
                TRUE
            );
            for end in [h, c] {
                assert_eq!(GetNamedPipeClientProcessId(end, p), TRUE);
                assert_eq!(GetNamedPipeServerProcessId(end, p.add(1)), TRUE);
                assert_eq!(GetNamedPipeClientSessionId(end, p.add(2)), TRUE);
                assert_eq!(GetNamedPipeServerSessionId(end, p.add(3)), TRUE);
                assert_eq!(
                    (p.read_unaligned(), p.add(1).read_unaligned()),
                    (std::process::id(), std::process::id())
                );
                assert_eq!(
                    (p.add(2).read_unaligned(), p.add(3).read_unaligned()),
                    (session, session)
                );
            }
            assert_eq!(get(c, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            let mut computer = [0xabu8; 514];
            let wide = computer.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetNamedPipeClientComputerNameW(h, wide, 256), TRUE);
            assert_eq!(from_wide(wide), crate::config::app_config().computer_name);
            assert_eq!((computer[0], computer[513]), (0xab, 0xab));
            assert_eq!(DisconnectNamedPipe(h), TRUE);
            assert_eq!(get(h, p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);
            let replacement = client(name);
            assert_eq!(get(h, p), TRUE);
            assert_eq!(get(c, p), FALSE);
            assert_eq!(teb::last_error(), ERROR_PIPE_NOT_CONNECTED);
            drop(replacement);
            assert_eq!(get(h, p), TRUE);
            assert_eq!(get(INVALID_HANDLE_VALUE, p), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!((storage[0], storage[17]), (0xab, 0xab));
        }
    }

    #[test]
    fn byte_pipe_nowait_does_not_queue_empty_reads_or_connects() {
        let name = b"\\\\.\\pipe\\port-nowait-state\0".as_ptr();
        unsafe {
            let listener = server(name, NOWAIT, 1);
            assert_eq!(ConnectNamedPipe(listener.0, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_PIPE_LISTENING);
            let client = client(name);
            assert_eq!(
                SetNamedPipeHandleState(client.0, &READ_MESSAGE, null(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut got = 12;
            let mut byte = 0xabu8;
            let dst = std::ptr::addr_of_mut!(byte).cast();
            assert_eq!(ReadFile(listener.0, dst, 1, &mut got, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_NO_DATA);
            assert_eq!(got, 0);
            let mut ov: OVERLAPPED = std::mem::zeroed();
            assert_eq!(ReadFile(listener.0, dst, 1, &mut got, &mut ov), FALSE);
            assert_eq!(teb::last_error(), ERROR_NO_DATA);
            assert_eq!(
                WriteFile(client.0, b"x".as_ptr().cast(), 1, &mut got, null_mut()),
                TRUE
            );
            assert_eq!(ReadFile(listener.0, dst, 1, &mut got, null_mut()), TRUE);
            assert_eq!((byte, got), (b'x', 1));
            drop(client);
            assert_eq!(ConnectNamedPipe(listener.0, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_NO_DATA);
            assert_eq!(DisconnectNamedPipe(listener.0), TRUE);
            assert_eq!(
                SetNamedPipeHandleState(listener.0, &0, null(), null()),
                TRUE
            );
            assert_eq!(
                GetNamedPipeHandleStateA(
                    listener.0,
                    &mut got,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0
                ),
                TRUE
            );
            assert_eq!(got, 0);
        }
    }

    #[test]
    fn call_named_pipe_round_trips_and_rejects_ordinary_file_names() {
        let name = b"\\\\.\\pipe\\port-call-local\0".as_ptr();
        let mut response = [0xccu8; 16];
        let mut count = [0xabu8; 6];
        unsafe {
            let got = count.as_mut_ptr().add(1).cast::<u32>();
            let dst = response.as_mut_ptr().cast();
            assert_eq!(
                CallNamedPipeA(b"ordinary.bin\0".as_ptr(), null(), 0, dst, 16, got, 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_NAME);
            assert_eq!(CallNamedPipeA(name, null(), 0, dst, 16, got, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(count, [0xab; 6]);
            let listener = server(name, TYPE_MESSAGE | READ_MESSAGE | NOWAIT, 1);
            let raw = listener.0 as usize;
            std::mem::forget(listener);
            // Bound the service side so a broken open or send cannot hang this test.
            let worker = std::thread::spawn(move || {
                let listener = Pipe(raw as HANDLE);
                let mut request = [0u8; 16];
                let mut read = 0;
                let deadline = Instant::now() + Duration::from_secs(5);
                while ReadFile(
                    listener.0,
                    request.as_mut_ptr().cast(),
                    16,
                    &mut read,
                    null_mut(),
                ) == FALSE
                {
                    assert!(matches!(
                        teb::last_error(),
                        ERROR_PIPE_LISTENING | ERROR_NO_DATA
                    ));
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                assert_eq!(&request[..read as usize], b"ping");
                assert_eq!(
                    WriteFile(
                        listener.0,
                        b"answer".as_ptr().cast(),
                        6,
                        &mut read,
                        null_mut()
                    ),
                    TRUE
                );
                assert_eq!(read, 6);
            });
            let ok = CallNamedPipeA(name, b"ping".as_ptr().cast(), 4, dst, 16, got, 100);
            worker.join().unwrap();
            assert_eq!(ok, TRUE);
            assert_eq!(got.read_unaligned(), 6);
            assert_eq!(&response[..6], b"answer");
            assert_eq!((count[0], count[5]), (0xab, 0xab));
        }
    }
}
