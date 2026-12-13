//! Message boundaries on the existing local pipe transport. The payload
//! stays in the socket for backpressure, poll, cancellation and ordering.
//! A queue per direction records which bytes belong to each WriteFile.
//! Cases follow Wine 12.0-rc2 dlls/kernel32/tests/pipe.c,
//! dlls/kernelbase/sync.c and server/named_pipe.c (Copyright 1998
//! Alexandre Julliard, 2001 Mike McCormack, 2016 Jacek Caban).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const OVERFLOW: usize = 0x8000_0005;

struct Frame {
    remaining: usize,
    fragment: bool,
    stream: bool,
    canceled: bool,
}

#[derive(Default)]
struct Queue {
    frames: VecDeque<Frame>,
    available: usize,
}

// A writer may need to discard bytes from the other end when canceled.
// A weak reference pins the correct endpoint only during that drain.
// Holding an fd number after disconnect would risk consuming a new pipe.
enum Reader {
    Server(std::sync::Weak<PipeConn>),
    Client(std::sync::Weak<FileObj>),
}

#[derive(Default)]
pub(super) struct Direction(Mutex<Queue>, OnceLock<Reader>);

pub(super) fn bind_readers(server: &Arc<PipeConn>, client: &Arc<FileObj>) {
    if let Some(incoming) = client.messages(None, true) {
        let _ = incoming.1.set(Reader::Client(Arc::downgrade(client)));
    }
    if let Some(outgoing) = client.messages(None, false) {
        let _ = outgoing.1.set(Reader::Server(Arc::downgrade(server)));
    }
}

impl Queue {
    /// Remove canceled data only when it reaches the front. The length
    /// comes from successful socket writes less bytes already delivered,
    /// never from an untrusted request or the following frame.
    fn drain_canceled(&mut self, fd: i32) -> Result<(), i32> {
        while let Some(frame) = self.frames.front_mut().filter(|f| f.canceled) {
            let mut buf = [0u8; 4096];
            let take = frame.remaining.min(buf.len());
            match unsafe { try_nonblocking_pipe_read_raw(fd, buf.as_mut_ptr(), take)? } {
                Some(0) => return Err(libc::EPIPE),
                Some(got) => frame.remaining -= got,
                None => return Err(libc::EAGAIN),
            }
            if frame.remaining == 0 {
                self.frames.pop_front();
            }
        }
        Ok(())
    }

    fn cancel_tail(&mut self, written: usize) -> bool {
        let Some(tail) = self.frames.back_mut() else {
            return false;
        };
        if !tail.fragment
            || tail.remaining == 0
            || tail.remaining > written
            || tail.remaining > self.available
        {
            return false;
        }
        tail.fragment = false;
        tail.canceled = true;
        self.available -= tail.remaining;
        true
    }

    fn consume(&mut self, mut count: usize) -> bool {
        self.available -= count;
        while let Some(frame) = self.frames.front_mut() {
            if count < frame.remaining {
                frame.remaining -= count;
                return !frame.stream;
            }
            count -= frame.remaining;
            let more = frame.fragment && !frame.stream;
            self.frames.pop_front();
            if count == 0 {
                return more;
            }
        }
        false
    }
}

/// Update the message index under the same lock as the nonblocking
/// socket write. Never hold the lock while polling for more space.
pub(super) unsafe fn write(
    file: &FileObj,
    conn: Option<&PipeConn>,
    fd: i32,
    buf: *const u8,
    n: usize,
    continued: bool,
    transaction: bool,
) -> Result<Option<usize>, i32> {
    let Some(lane) = file.messages(conn, false) else {
        return try_nonblocking_pipe_write(fd, buf, n);
    };
    if n != 0 && !continued && !crate::kernel32::memory::guest_io_accessible(buf as usize, n, false)
    {
        return Err(libc::EFAULT);
    }
    let mut queue = lane.0.lock().unwrap();
    queue.frames.try_reserve(1).map_err(|_| libc::ENOMEM)?;
    if n == 0 {
        // A private byte wakes a blocking read or reactor poll. Keep it
        // in the same FIFO and backpressure path as nonempty messages.
        return match try_nonblocking_pipe_write_raw(fd, &0, 1)? {
            Some(1) => {
                queue.frames.push_back(Frame {
                    remaining: 0,
                    fragment: false,
                    stream: false,
                    canceled: false,
                });
                Ok(Some(0))
            }
            Some(_) => Err(libc::EPIPE),
            None => Ok(None),
        };
    }
    let Some(sent) = try_nonblocking_pipe_write(fd, buf, n)? else {
        return Ok(None);
    };
    if sent != 0 {
        queue.available += sent;
        if let Some(tail) = queue.frames.back_mut().filter(|f| continued && f.fragment) {
            tail.remaining += sent;
            tail.fragment = sent < n;
        } else {
            // The existing byte-mode overlapped transaction adapter is a
            // streaming write. Preserve its partial-read contract when a
            // request exceeds socket capacity and spans reactor turns.
            let stream = transaction && !file.reads_messages() && (sent < n || continued);
            queue.frames.push_back(Frame {
                remaining: sent,
                fragment: sent < n,
                stream,
                canceled: false,
            });
        }
    }
    Ok(Some(sent))
}

/// A nonblocking write can complete successfully with a short count.
/// Finish this message before allowing another writer to advance.
pub(super) fn finish_fragment(file: &FileObj, conn: Option<&PipeConn>) {
    if let Some(lane) = file.messages(conn, false) {
        if let Some(tail) = lane.0.lock().unwrap().frames.back_mut() {
            tail.fragment = false;
        }
    }
}

/// As in reselect_write_queue, cancellation removes the unread message
/// tail. Earlier messages keep their FIFO position. Drain immediately
/// when possible to release socket capacity for a pending successor.
pub(super) fn cancel_fragment(file: &FileObj, conn: Option<&PipeConn>, written: usize) {
    let Some(lane) = file.messages(conn, false) else {
        return;
    };
    let mut queue = lane.0.lock().unwrap();
    if !queue.cancel_tail(written) {
        return;
    }
    match lane.1.get() {
        Some(Reader::Server(weak)) => {
            if let Some(server) = weak.upgrade() {
                let _ = queue.drain_canceled(server.fd());
            }
        }
        Some(Reader::Client(weak)) => {
            if let Some(client) = weak.upgrade() {
                let _ = queue.drain_canceled(client.fd());
            }
        }
        None => (),
    }
}

pub(super) fn has_frames(file: &FileObj, conn: Option<&PipeConn>) -> bool {
    file.messages(conn, true)
        .is_some_and(|lane| lane.0.lock().unwrap().frames.iter().any(|f| !f.canceled))
}

unsafe fn read_once(
    lane: &Direction,
    messages: bool,
    fd: i32,
    buf: *mut u8,
    n: usize,
) -> Result<Option<(usize, usize)>, i32> {
    let mut queue = lane.0.lock().unwrap();
    if let Err(error) = queue.drain_canceled(fd) {
        return if error == libc::EAGAIN {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let Some(first) = queue.frames.front() else {
        // Distinguish a live empty pipe from an EOF without consuming an
        // untracked byte. All indexed sends use this same lane lock.
        let mut byte = 0u8;
        let got = libc::recv(
            fd,
            (&mut byte as *mut u8).cast(),
            1,
            libc::MSG_DONTWAIT | libc::MSG_PEEK,
        );
        return if got == 0 {
            Ok(Some((STATUS_PIPE_BROKEN, 0)))
        } else if got < 0 {
            match last_errno() {
                libc::EAGAIN | libc::EINTR => Ok(None),
                e => Err(e),
            }
        } else {
            Err(libc::EIO)
        };
    };
    let target = n.min(if messages {
        first.remaining
    } else {
        queue.available
    });
    // Validate the whole destination before consuming bytes or wake markers.
    if !crate::kernel32::memory::guest_io_accessible(buf as usize, target, true) {
        return Err(libc::EFAULT);
    }
    let mut done = 0;
    loop {
        let Some(front) = queue.frames.front() else {
            return Ok(Some((STATUS_SUCCESS, done)));
        };
        if front.remaining == 0 {
            // Empty frames are visible as a zero-byte message read. When a
            // byte-mode reader requests data spanning several messages,
            // consume their private wake bytes without exposing them.
            let mut byte = 0;
            match try_nonblocking_pipe_read_raw(fd, &mut byte, 1)? {
                Some(1) => {
                    queue.frames.pop_front();
                }
                Some(_) => return Ok(Some((STATUS_PIPE_BROKEN, done))),
                None if done == 0 => return Ok(None),
                None => return Ok(Some((STATUS_SUCCESS, done))),
            }
        } else if target == 0 {
            return Ok(Some((if messages { OVERFLOW } else { STATUS_SUCCESS }, 0)));
        } else {
            // Limit each recv to consecutive payload bytes. A private
            // marker or a canceled tail requires a separate raw recv.
            let available = if messages {
                front.remaining
            } else {
                queue
                    .frames
                    .iter()
                    .take_while(|f| !f.canceled && f.remaining != 0)
                    .map(|f| f.remaining)
                    .sum()
            };
            let count = (target - done).min(available);
            let Some(got) = try_nonblocking_pipe_read(fd, buf.add(done), count)? else {
                return if done == 0 {
                    Ok(None)
                } else {
                    Ok(Some((STATUS_SUCCESS, done)))
                };
            };
            if got == 0 {
                return Ok(Some((STATUS_PIPE_BROKEN, done)));
            }
            done += got;
            if queue.consume(got) && messages {
                return Ok(Some((OVERFLOW, done)));
            }
        }
        // Dropping the last byte of a predecessor may make a canceled
        // fragment drainable, including when this request is now complete.
        if queue.drain_canceled(fd).is_err() || done == target {
            return Ok(Some((STATUS_SUCCESS, done)));
        }
    }
}

/// Wine server/named_pipe.c reselect_read_queue pairs the oldest
/// pending read with the first frame. Poll can report just one of
/// several entries for the same descriptor. Only poll the oldest read
/// in each direction, including read phases of completed requests.
pub(super) fn queued_read(
    pending: &[Arc<PendingPipeOp>],
    file: &Arc<FileObj>,
    conn: Option<&Arc<PipeConn>>,
) -> bool {
    file.message_pipe()
        && pending.iter().any(|op| {
            (matches!(op.kind, PipeOpKind::Read)
                || (matches!(op.kind, PipeOpKind::Transact { .. })
                    && op.write_done.load(Ordering::Acquire)))
                && !op.done.load(Ordering::Acquire)
                && same_pipe_write_stream(op, file, conn)
        })
}

/// Synchronous and immediate reads must not take a queued reader's
/// message between the writer waking poll and the reactor running.
pub(super) unsafe fn begin_read(
    file: &Arc<FileObj>,
    conn: Option<Arc<PipeConn>>,
    fd: i32,
    buf: *mut u8,
    n: usize,
    wait: bool,
) -> Result<Option<(usize, usize)>, i32> {
    let cancel_wake = if wait { pending::SyncWake::new() } else { None };
    let _sync_guard = cancel_wake.as_ref().map(|wake| {
        let wake_c = Arc::clone(wake);
        pending::register_sync_io(
            None,
            Arc::new(move || {
                let cancelled = wake_c.cancel();
                if cancelled {
                    pipe_reactor().gen_cv.notify_all();
                }
                cancelled
            }),
        )
    });
    let _pending = wait.then(PendingIo::begin);
    if file.message_pipe() {
        let reactor = pipe_reactor();
        let mut state = reactor.state.lock().unwrap();
        while queued_read(&state.ops, file, conn.as_ref()) {
            if !wait {
                return Ok(None);
            }
            if cancel_wake.as_deref().is_some_and(pending::SyncWake::is_cancelled) {
                return Ok(Some((STATUS_CANCELLED, 0)));
            }
            state = reactor.gen_cv.wait(state).unwrap();
        }
    }
    let result = read_with_cancel(file, conn.as_deref(), fd, buf, n, wait, cancel_wake.as_deref());
    if let Some(wake) = cancel_wake.as_deref() {
        wake.finish();
    }
    result
}

pub(super) unsafe fn read(
    file: &FileObj,
    conn: Option<&PipeConn>,
    fd: i32,
    buf: *mut u8,
    n: usize,
    wait: bool,
) -> Result<Option<(usize, usize)>, i32> {
    read_with_cancel(file, conn, fd, buf, n, wait, None)
}

unsafe fn read_with_cancel(
    file: &FileObj,
    conn: Option<&PipeConn>,
    fd: i32,
    buf: *mut u8,
    n: usize,
    wait: bool,
    cancel: Option<&pending::SyncWake>,
) -> Result<Option<(usize, usize)>, i32> {
    let Some(lane) = file.messages(conn, true) else {
        return try_nonblocking_pipe_read(fd, buf, n).map(|r| {
            r.map(|k| {
                (
                    if k == 0 {
                        STATUS_PIPE_BROKEN
                    } else {
                        STATUS_SUCCESS
                    },
                    k,
                )
            })
        });
    };
    loop {
        if cancel.is_some_and(pending::SyncWake::is_cancelled) {
            return Ok(Some((STATUS_CANCELLED, 0)));
        }
        let result = read_once(lane, file.reads_messages(), fd, buf, n)?;
        if result.is_some() || !wait {
            return Ok(result);
        }
        if let Some(wake) = cancel {
            let mut pfds = [
                libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: wake.read_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            if libc::poll(pfds.as_mut_ptr(), 2, -1) < 0 {
                let error = last_errno();
                if error != libc::EINTR {
                    return Err(error);
                }
            }
        } else {
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            if libc::poll(&mut poll, 1, -1) < 0 {
                let error = last_errno();
                if error != libc::EINTR {
                    return Err(error);
                }
            }
        }
    }
}

pub(super) unsafe fn peek(
    lane: &Direction,
    fd: i32,
    buf: LPVOID,
    size: u32,
) -> Result<(u32, u32, u32), u32> {
    let mut queue = lane.0.lock().unwrap();
    queue.drain_canceled(fd).map_err(errno_to_win32)?;
    let first = queue.frames.front().map_or(0, |f| f.remaining);
    if queue.frames.is_empty() {
        let mut byte = 0u8;
        let n = libc::recv(
            fd,
            (&mut byte as *mut u8).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        );
        if n == 0 {
            return Err(err::ERROR_BROKEN_PIPE);
        }
        if n < 0 && !matches!(last_errno(), libc::EAGAIN | libc::EINTR) {
            return Err(err::ERROR_BROKEN_PIPE);
        }
    }
    let len = if buf.is_null() {
        0
    } else {
        first.min(size as usize)
    };
    let copied = if len == 0 {
        0
    } else {
        if !crate::kernel32::memory::guest_io_accessible(buf as usize, len, true) {
            return Err(err::ERROR_NOACCESS);
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        data.resize(len, 0u8);
        let n = libc::recv(
            fd,
            data.as_mut_ptr().cast(),
            len,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        );
        if n < 0 {
            return Err(errno_to_win32(last_errno()));
        }
        crate::kernel32::memory::write_guest_io_bytes(buf.cast(), &data[..n as usize])
            .map_err(errno_to_win32)?;
        n as usize
    };
    Ok((
        copied as u32,
        queue.available as u32,
        (first - copied) as u32,
    ))
}

#[cfg(test)]
mod tests {
    use super::super::pipes::{ERROR_NO_DATA, NOWAIT, READ_MESSAGE, TYPE_MESSAGE};
    use super::*;
    use std::ptr::{null, null_mut};

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                crate::kernel32::threads::CloseHandle(self.0);
            }
        }
    }

    unsafe fn pair(name: &str, mode: u32) -> (Handle, Handle) {
        let path = to_wide_z(&format!(
            r"\\.\pipe\port-messages-{}-{name}",
            std::process::id()
        ));
        let srv = CreateNamedPipeW(
            path.as_ptr(),
            0x4000_0003,
            mode,
            1,
            2048,
            2048,
            0,
            null_mut(),
        );
        assert_ne!(srv, INVALID_HANDLE_VALUE);
        let cli = CreateFileW(
            path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null_mut(),
            OPEN_EXISTING,
            0x4000_0000,
            null_mut(),
        );
        assert_ne!(cli, INVALID_HANDLE_VALUE);
        (Handle(srv), Handle(cli))
    }

    unsafe fn send(handle: HANDLE, bytes: &[u8]) {
        let mut count = u32::MAX;
        assert_eq!(
            WriteFile(
                handle,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                &mut count,
                null_mut()
            ),
            TRUE
        );
        assert_eq!(count as usize, bytes.len());
    }

    #[test]
    fn message_boundaries_peek_short_reads_byte_mode_and_empty_writes() {
        unsafe {
            let (srv, cli) = pair("boundaries", TYPE_MESSAGE | READ_MESSAGE | NOWAIT);
            let mut raw = [0xadu8; 14];
            let count = raw.as_mut_ptr().add(1).cast::<u32>();
            let avail = raw.as_mut_ptr().add(5).cast::<u32>();
            let left = raw.as_mut_ptr().add(9).cast::<u32>();
            let mut data = [0xccu8; 9];
            let buf = data.as_mut_ptr().cast();
            send(cli.0, b"first");
            send(cli.0, b"two");
            assert_eq!(PeekNamedPipe(srv.0, buf, 2, count, avail, left), TRUE);
            assert_eq!(
                (
                    count.read_unaligned(),
                    avail.read_unaligned(),
                    left.read_unaligned()
                ),
                (2, 8, 3)
            );
            assert_eq!(&data[..3], b"fi\xcc");
            assert_eq!(ReadFile(srv.0, buf, 3, count, null_mut()), FALSE);
            assert_eq!(
                (teb::last_error(), count.read_unaligned()),
                (err::ERROR_MORE_DATA, 3)
            );
            assert_eq!(&data[..3], b"fir");
            assert_eq!(PeekNamedPipe(srv.0, buf, 9, count, avail, left), TRUE);
            assert_eq!(
                (
                    count.read_unaligned(),
                    avail.read_unaligned(),
                    left.read_unaligned()
                ),
                (2, 5, 0)
            );
            assert_eq!(&data[..2], b"st");
            assert_eq!(ReadFile(srv.0, buf, 9, count, null_mut()), TRUE);
            assert_eq!((count.read_unaligned(), &data[..2]), (2, &b"st"[..]));
            assert_eq!(ReadFile(srv.0, buf, 9, count, null_mut()), TRUE);
            assert_eq!((count.read_unaligned(), &data[..3]), (3, &b"two"[..]));
            assert_eq!(ReadFile(srv.0, buf, 9, count, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_NO_DATA);
            // The default client byte mode can read across frames. Peeking
            // still observes a single frame even in byte mode.
            assert_eq!(
                SetNamedPipeHandleState(cli.0, &NOWAIT, null(), null()),
                TRUE
            );
            send(srv.0, b"abc");
            send(srv.0, b"def");
            assert_eq!(PeekNamedPipe(cli.0, buf, 9, count, avail, left), TRUE);
            assert_eq!(
                (
                    count.read_unaligned(),
                    avail.read_unaligned(),
                    left.read_unaligned()
                ),
                (3, 6, 0)
            );
            assert_eq!(ReadFile(cli.0, buf, 9, count, null_mut()), TRUE);
            assert_eq!((count.read_unaligned(), &data[..6]), (6, &b"abcdef"[..]));
            send(srv.0, b"");
            send(srv.0, b"aa");
            send(srv.0, b"");
            send(srv.0, b"bb");
            assert_eq!(ReadFile(cli.0, buf, 9, count, null_mut()), TRUE);
            assert_eq!((count.read_unaligned(), &data[..4]), (4, &b"aabb"[..]));
            assert_eq!(
                SetNamedPipeHandleState(cli.0, &(NOWAIT | READ_MESSAGE), null(), null()),
                TRUE
            );
            send(srv.0, b"");
            send(srv.0, b"last");
            assert_eq!(PeekNamedPipe(cli.0, buf, 9, count, avail, left), TRUE);
            assert_eq!(
                (
                    count.read_unaligned(),
                    avail.read_unaligned(),
                    left.read_unaligned()
                ),
                (0, 4, 0)
            );
            assert_eq!(ReadFile(cli.0, buf, 9, count, null_mut()), TRUE);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(ReadFile(cli.0, buf, 9, count, null_mut()), TRUE);
            assert_eq!((count.read_unaligned(), &data[..4]), (4, &b"last"[..]));
            assert_eq!((raw[0], raw[13]), (0xad, 0xad));
        }
    }

    #[test]
    fn pending_message_short_read_reports_bytes_and_one_failed_packet() {
        unsafe {
            let (srv, cli) = pair("pending", TYPE_MESSAGE | READ_MESSAGE);
            let port = Handle(CreateIoCompletionPort(srv.0, null_mut(), 0x1221, 1));
            assert!(!port.0.is_null());
            let duplicate = Handle(handles::duplicate(srv.0).unwrap());
            assert!(CreateIoCompletionPort(duplicate.0, port.0, 0xdead, 1).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(CreateIoCompletionPort(duplicate.0, null_mut(), 0xbeef, 1).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut data = [0xccu8; 8];
            let mut ov: OVERLAPPED = std::mem::zeroed();
            let mut n = 0;
            assert_eq!(
                ReadFile(srv.0, data.as_mut_ptr().cast(), 2, &mut n, &mut ov),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            send(cli.0, b"guest");
            let mut key = 0;
            let mut actual = null_mut();
            assert_eq!(
                GetQueuedCompletionStatus(port.0, &mut n, &mut key, &mut actual, 3000),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_MORE_DATA);
            assert_eq!((n, key, actual), (2, 0x1221, &mut ov as *mut OVERLAPPED));
            assert_eq!(
                GetOverlappedResultEx(srv.0, &mut ov, &mut n, 0, FALSE),
                FALSE
            );
            assert_eq!((teb::last_error(), n), (err::ERROR_MORE_DATA, 2));
            assert_eq!(&data[..3], b"gu\xcc");
            assert_eq!(
                GetQueuedCompletionStatus(port.0, &mut n, &mut key, &mut actual, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), WAIT_TIMEOUT);
            assert_eq!(
                SetNamedPipeHandleState(srv.0, &(READ_MESSAGE | NOWAIT), null(), null()),
                TRUE
            );
            assert_eq!(
                ReadFile(srv.0, data.as_mut_ptr().cast(), 8, &mut n, null_mut()),
                TRUE
            );
            assert_eq!((n, &data[..3]), (3, &b"est"[..]));
        }
    }

    #[test]
    fn zero_length_reads_wait_for_messages_and_empty_sends_follow_the_writer_fifo() {
        unsafe {
            let (srv, cli) = pair("empty-fifo", TYPE_MESSAGE | READ_MESSAGE);
            let reads = Handle(CreateIoCompletionPort(srv.0, null_mut(), 10, 1));
            let writes = Handle(CreateIoCompletionPort(cli.0, null_mut(), 20, 1));
            let mut first: OVERLAPPED = std::mem::zeroed();
            let mut second: OVERLAPPED = std::mem::zeroed();
            let mut empty: OVERLAPPED = std::mem::zeroed();
            let mut data: OVERLAPPED = std::mem::zeroed();
            let mut byte = 0xccu8;
            let buf = (&mut byte as *mut u8).cast();
            let mut count = 0;
            assert_eq!(
                ReadFile(srv.0, null_mut(), 0, &mut count, &mut first),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(ReadFile(srv.0, buf, 1, &mut count, &mut second), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            let file = get_file(cli.0).unwrap();
            let target = file.io_pipe_target().unwrap();
            let turn = pipe_reactor()
                .acquire_sync_write_turn(cli.0, &file, target.conn(), target.fd())
                .unwrap();
            assert_eq!(WriteFile(cli.0, null(), 0, &mut count, &mut empty), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(
                WriteFile(cli.0, b"x".as_ptr().cast(), 1, &mut count, &mut data),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            drop(turn);
            let mut actual = null_mut();
            let mut key = 0;
            for (port, expected_key, expected_bytes, request) in [
                (writes.0, 20, 0, &mut empty),
                (writes.0, 20, 1, &mut data),
                (reads.0, 10, 0, &mut first),
                (reads.0, 10, 1, &mut second),
            ] {
                assert_eq!(
                    GetQueuedCompletionStatus(port, &mut count, &mut key, &mut actual, 3000),
                    TRUE
                );
                assert_eq!(
                    (key, count, actual),
                    (expected_key, expected_bytes, request as *mut OVERLAPPED)
                );
            }
            assert_eq!(byte, b'x');
            send(cli.0, b"z");
            assert_eq!(
                ReadFile(srv.0, null_mut(), 0, &mut count, null_mut()),
                FALSE
            );
            assert_eq!((teb::last_error(), count), (err::ERROR_MORE_DATA, 0));
            assert_eq!(ReadFile(srv.0, buf, 1, &mut count, null_mut()), TRUE);
            assert_eq!((count, byte), (1, b'z'));
        }
    }

    #[test]
    fn transactions_refuse_stale_replies_and_honor_empty_request_and_response() {
        unsafe {
            let (srv, cli) = pair(
                "transaction-admission",
                TYPE_MESSAGE | READ_MESSAGE | NOWAIT,
            );
            let mut count = 13;
            let mut ov: OVERLAPPED = std::mem::zeroed();
            let mut byte = 0xccu8;
            let buf = (&mut byte as *mut u8).cast();
            assert_eq!(
                TransactNamedPipe(srv.0, null(), 0, buf, 1, &mut count, &mut ov),
                FALSE
            );
            assert_eq!((teb::last_error(), count), (err::ERROR_NOT_SUPPORTED, 0));
            assert_eq!(
                SetNamedPipeHandleState(cli.0, &READ_MESSAGE, null(), null()),
                TRUE
            );
            send(srv.0, b"z");
            assert_eq!(
                TransactNamedPipe(cli.0, null(), 0, buf, 1, &mut count, &mut ov),
                FALSE
            );
            assert_eq!((teb::last_error(), count), (ERROR_PIPE_BUSY, 0));
            assert_eq!(ReadFile(cli.0, buf, 1, &mut count, null_mut()), TRUE);
            assert_eq!((byte, count), (b'z', 1));
            assert_eq!(ReadFile(srv.0, buf, 1, &mut count, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_NO_DATA);
            assert_eq!(
                TransactNamedPipe(cli.0, null(), 0, null_mut(), 0, &mut count, &mut ov),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(ReadFile(srv.0, buf, 1, &mut count, null_mut()), TRUE);
            assert_eq!(count, 0);
            send(srv.0, b"");
            assert_eq!(
                GetOverlappedResultEx(cli.0, &mut ov, &mut count, 3000, FALSE),
                TRUE
            );
            assert_eq!(count, 0);
        }
    }

    #[test]
    fn cancel_discards_the_unread_fragment_between_completed_and_new_messages() {
        unsafe {
            let (srv, cli) = pair("cancel-boundary", TYPE_MESSAGE | READ_MESSAGE | NOWAIT);
            let mut first: OVERLAPPED = std::mem::zeroed();
            let mut second: OVERLAPPED = std::mem::zeroed();
            let mut third: OVERLAPPED = std::mem::zeroed();
            let mut count = 0;
            send(cli.0, b"keep");
            let payload = vec![0xa7u8; 512 * 1024];
            assert_eq!(
                WriteFile(
                    cli.0,
                    payload.as_ptr().cast(),
                    payload.len() as u32,
                    &mut count,
                    &mut first
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(WriteFile(cli.0, null(), 0, &mut count, &mut second), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(
                WriteFile(cli.0, b"next".as_ptr().cast(), 4, &mut count, &mut third),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(CancelIoEx(cli.0, &mut first), TRUE);
            assert_eq!(
                GetOverlappedResultEx(cli.0, &mut first, &mut count, 3000, FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_OPERATION_ABORTED);
            let mut available = 0;
            let mut bytes = [0xeeu8; 8];
            let buf = bytes.as_mut_ptr().cast();
            assert_eq!(
                PeekNamedPipe(srv.0, buf, 8, &mut count, &mut available, null_mut()),
                TRUE
            );
            assert_eq!((count, &bytes[..4]), (4, &b"keep"[..]));
            assert!(matches!(available, 4 | 8));
            assert_eq!(ReadFile(srv.0, buf, 8, &mut count, null_mut()), TRUE);
            assert_eq!((count, &bytes[..4]), (4, &b"keep"[..]));
            assert_eq!(
                GetOverlappedResultEx(cli.0, &mut second, &mut count, 3000, FALSE),
                TRUE
            );
            assert_eq!(count, 0);
            assert_eq!(
                GetOverlappedResultEx(cli.0, &mut third, &mut count, 3000, FALSE),
                TRUE
            );
            assert_eq!(count, 4);
            assert_eq!(
                PeekNamedPipe(srv.0, buf, 8, &mut count, &mut available, null_mut()),
                TRUE
            );
            assert_eq!((count, available), (0, 4));
            assert_eq!(ReadFile(srv.0, null_mut(), 0, &mut count, null_mut()), TRUE);
            assert_eq!(count, 0);
            assert_eq!(ReadFile(srv.0, buf, 8, &mut count, null_mut()), TRUE);
            assert_eq!((count, &bytes[..4]), (4, &b"next"[..]));
            assert_eq!(ReadFile(srv.0, buf, 8, &mut count, null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_NO_DATA);
        }
    }

    #[test]
    fn cancel_after_partial_read_releases_capacity_and_keeps_the_delivered_prefix() {
        unsafe {
            let (srv, cli) = pair("cancel-partial", TYPE_MESSAGE | READ_MESSAGE);
            assert_eq!(
                SetNamedPipeHandleState(cli.0, &(READ_MESSAGE | NOWAIT), null(), null()),
                TRUE
            );
            let mut request: OVERLAPPED = std::mem::zeroed();
            let payload = vec![0xa7u8; 512 * 1024];
            let mut count = 0;
            assert_eq!(
                WriteFile(
                    srv.0,
                    payload.as_ptr().cast(),
                    payload.len() as u32,
                    &mut count,
                    &mut request
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            let mut data = [0xccu8; 9];
            assert_eq!(
                ReadFile(cli.0, data.as_mut_ptr().cast(), 3, &mut count, null_mut()),
                FALSE
            );
            assert_eq!((count, teb::last_error()), (3, err::ERROR_MORE_DATA));
            assert_eq!(CancelIoEx(srv.0, &mut request), TRUE);
            assert_eq!(
                GetOverlappedResultEx(srv.0, &mut request, &mut count, 3000, FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_OPERATION_ABORTED);
            assert_eq!(
                SetNamedPipeHandleState(srv.0, &(READ_MESSAGE | NOWAIT), null(), null()),
                TRUE
            );
            // No read or peek is needed to free space for a successor.
            send(srv.0, b"after");
            assert_eq!(
                ReadFile(
                    cli.0,
                    data.as_mut_ptr().add(3).cast(),
                    6,
                    &mut count,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(count, 5);
            assert_eq!(&data, b"\xa7\xa7\xa7after\xcc");
        }
    }

    #[test]
    fn impossible_cancel_lengths_leave_the_frame_intact() {
        let mut queue = Queue::default();
        queue.available = 12;
        queue.frames.push_back(Frame {
            remaining: 12,
            fragment: true,
            stream: false,
            canceled: false,
        });
        assert!(!queue.cancel_tail(11));
        assert_eq!(queue.available, 12);
        assert!(!queue.frames[0].canceled);
        assert!(queue.cancel_tail(12));
        assert!(!queue.cancel_tail(12));
        assert_eq!(queue.available, 0);
    }

    #[test]
    fn byte_pipe_transaction_does_not_send_a_request() {
        unsafe {
            let (srv, cli) = pair("byte-transact", NOWAIT);
            let mut n = 17;
            let mut data = [0xccu8; 4];
            assert_eq!(
                TransactNamedPipe(
                    cli.0,
                    b"a".as_ptr().cast(),
                    1,
                    data.as_mut_ptr().cast(),
                    4,
                    &mut n,
                    null_mut()
                ),
                FALSE
            );
            assert_eq!((teb::last_error(), n), (230, 0));
            assert_eq!(
                ReadFile(srv.0, data.as_mut_ptr().cast(), 4, &mut n, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NO_DATA);
            assert_eq!(data, [0xcc; 4]);
        }
    }
}
