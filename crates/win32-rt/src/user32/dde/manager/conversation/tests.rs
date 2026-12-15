use super::*;
use crate::kernel32::memory::{
    VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::SeqCst};
use transaction::*;

const REQUEST: u32 = 0x20b0;
const COMPLETE: u32 = 0x8080;
const POKE: u32 = 0x4090;
const ADVSTART: u32 = 0x1030;
const ADVREQ: u32 = 0x2022;
const ADVDATA: u32 = 0x4010;
const ADVSTOP: u32 = 0x8040;
const ACK: u32 = 0x8000;

static SERVER: AtomicU32 = AtomicU32::new(0);
static SERVER_HANDLE: AtomicUsize = AtomicUsize::new(0);
static BLOCK: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug)]
struct Trace {
    kind: u32,
    tid: u32,
    conv: usize,
    first: usize,
    second: usize,
    data: Vec<u8>,
    arg: usize,
    context: u32,
}
static TRACE: Mutex<Vec<Trace>> = Mutex::new(Vec::new());

unsafe fn dispatch(
    _: u64,
    kind: u64,
    fmt: u64,
    conv: u64,
    first: u64,
    second: u64,
    data: u64,
    arg: u64,
    _: u64,
) -> u64 {
    let kind = kind as u32;
    let mut payload = Vec::new();
    if data > 1 {
        let len = DdeGetData(data as usize, null_mut(), 0, 0);
        payload.resize(len as usize, 0);
        DdeGetData(data as usize, payload.as_mut_ptr(), len, 0);
    }
    let context = if kind == XTYP_CONNECT && arg != 0 {
        (arg as *const u32).add(3).read_unaligned()
    } else {
        0
    };
    TRACE.lock().unwrap().push(Trace {
        kind,
        tid: crate::teb::thread_id(),
        conv: conv as usize,
        first: first as usize,
        second: second as usize,
        data: payload,
        arg: arg as usize,
        context,
    });
    if kind == XTYP_CONNECT_CONFIRM {
        SERVER_HANDLE.store(conv as usize, SeqCst);
    }
    match kind {
        XTYP_CONNECT | ADVSTART => 1,
        REQUEST if BLOCK.swap(false, SeqCst) => u64::MAX,
        REQUEST | ADVREQ => DdeCreateDataHandle(
            SERVER.load(SeqCst),
            b"answer\0".as_ptr(),
            7,
            0,
            second as usize,
            fmt as u32,
            0,
        ) as u64,
        POKE | ADVDATA => ACK as u64,
        _ => 0,
    }
}

fn with_guest(run: impl FnOnce(usize)) {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::tests::install_test_guest_dispatcher(Some(dispatch));
    TRACE.lock().unwrap().clear();
    SERVER_HANDLE.store(0, SeqCst);
    BLOCK.store(false, SeqCst);
    unsafe {
        // This executable guest page is never written or executed. The
        // scoped dispatcher records the exact eight callback slots.
        let page = VirtualAlloc(
            null_mut(),
            4096,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_EXECUTE_READ,
        );
        assert!(!page.is_null());
        run(page as usize);
        assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
    }
}

unsafe fn service(callback: usize) -> u32 {
    let mut id = 0;
    assert_eq!(DdeInitializeA(&mut id, callback, 0, 0), 0);
    SERVER.store(id, SeqCst);
    let name = DdeCreateStringHandleA(id, c"LocalDde.Test".as_ptr().cast(), 0);
    assert_eq!(DdeNameService(id, name, 0, DNS_REGISTER), 1);
    assert_eq!(DdeNameService(id, name, 0, DNS_REGISTER), 0);
    assert_eq!(DdeGetLastError(id), DMLERR_DLL_USAGE);
    assert_eq!(DdeFreeStringHandle(id, name), TRUE);
    id
}

unsafe fn client(callback: usize) -> (u32, usize, usize, usize) {
    let mut id = 0;
    assert_eq!(DdeInitializeW(&mut id, callback, APPCMD_CLIENTONLY, 0), 0);
    let atom = |text: &str| DdeCreateStringHandleW(id, crate::strings::to_wide_z(text).as_ptr(), 0);
    (id, atom("LocalDde.Test"), atom("topic"), atom("item"))
}

#[test]
fn dde_conversation_and_transaction_abis() {
    let _: unsafe extern "win64" fn(u32, usize, usize, *const u32) -> usize = DdeConnect;
    let _: unsafe extern "win64" fn(
        *const u8,
        u32,
        usize,
        usize,
        u32,
        u32,
        u32,
        *mut u32,
    ) -> usize = DdeClientTransaction;
    let _: unsafe extern "win64" fn(usize, u32, usize) -> BOOL = DdeSetUserHandle;
    for (name, target) in [
        ("DdeNameService", DdeNameService as *const ()),
        ("DdeConnect", DdeConnect as *const ()),
        ("DdeDisconnect", DdeDisconnect as *const ()),
        ("DdeConnectList", DdeConnectList as *const ()),
        ("DdeDisconnectList", DdeDisconnectList as *const ()),
        ("DdeQueryNextServer", DdeQueryNextServer as *const ()),
        ("DdeQueryConvInfo", DdeQueryConvInfo as *const ()),
        ("DdeSetUserHandle", DdeSetUserHandle as *const ()),
        ("DdeClientTransaction", DdeClientTransaction as *const ()),
        ("DdeAbandonTransaction", DdeAbandonTransaction as *const ()),
        ("DdeEnableCallback", DdeEnableCallback as *const ()),
        ("DdePostAdvise", DdePostAdvise as *const ()),
        ("DdeReconnect", DdeReconnect as *const ()),
    ] {
        assert_eq!(crate::lookup("user32.dll", name), Some(target), "{name}");
    }
}

#[test]
fn dde_paired_conversations_own_names_and_keep_unaligned_query_bounds() {
    with_guest(|va| unsafe {
        let (client, name, topic, item) = client(va);
        assert_eq!(DdeConnect(client, name, topic, null()), 0);
        assert_eq!(DdeGetLastError(client), DMLERR_NO_CONV_ESTABLISHED);
        let mut result = 0xdeadbeef;
        assert_eq!(
            DdeClientTransaction(null(), 0, 0, item, 1, REQUEST, 50, &mut result),
            0
        );
        assert_eq!(result, 0xdeadbeef);
        assert_eq!(DdeGetLastError(client), DMLERR_INVALIDPARAMETER);

        let server = service(va);
        let mut list = DdeConnectList(client, name, topic, 0, null());
        assert_ne!(list, 0);
        let h = DdeQueryNextServer(list, 0);
        assert_ne!(h, 0);
        assert_eq!(DdeQueryNextServer(list, h), 0);
        let server_conv = SERVER_HANDLE.load(SeqCst);
        assert_ne!(server_conv, 0);
        assert_ne!(h, server_conv);
        assert_eq!(DdeImpersonateClient(h), FALSE);
        assert_eq!(DdeGetLastError(client), DMLERR_INVALIDPARAMETER);
        assert_eq!(DdeImpersonateClient(server_conv), TRUE);
        let mut token = null_mut();
        assert_eq!(crate::advapi32::OpenThreadToken(
            crate::kernel32::threads::GetCurrentThread(), 8, TRUE, &mut token
        ), TRUE);
        assert_eq!(crate::advapi32::RevertToSelf(), TRUE);
        crate::kernel32::threads::CloseHandle(token);
        let previous = list;
        list = DdeConnectList(client, name, topic, previous, null());
        assert_ne!(list, previous);
        assert_eq!(DdeQueryNextServer(list, 0), h);
        assert_eq!(DdeFreeStringHandle(client, topic), TRUE);
        assert_eq!(DdeKeepStringHandle(client, topic), TRUE);
        assert_eq!(DdeSetUserHandle(h, QID_SYNC, 0x1213_1456_dead_beef), TRUE);
        let mut buf = [0xafu8; 146];
        let p = buf.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(144);
        assert_eq!(DdeQueryConvInfo(h, QID_SYNC, p), 144);
        assert_eq!((buf[0], buf[145]), (0xaf, 0xaf));
        let get = |n| p.add(n).cast::<usize>().read_unaligned();
        assert_eq!(get(8), 0x1213_1456_dead_beef);
        assert_eq!(get(24), name);
        assert_eq!(get(40), topic);
        assert_eq!(get(80), list);
        assert_eq!(p.add(100).cast::<u32>().read_unaligned(), 1200);
        assert!(window::exists(get(128)) && window::exists(get(136)));
        let partner = get(16);
        assert_eq!(DdeQueryConvInfo(partner, QID_SYNC, p), 144);
        assert_eq!(get(128), store().instances[&server].hwnd);
        assert_eq!(DdeDisconnect(partner), FALSE);
        buf.fill(0x55);
        p.cast::<u32>().write_unaligned(17);
        assert_eq!(DdeQueryConvInfo(h, QID_SYNC, p), 17);
        assert_eq!(buf[18], 0x55);
        assert_eq!(DdeDisconnectList(list), TRUE);
        assert_eq!(DdeImpersonateClient(server_conv), FALSE);
        assert_eq!(DdeDisconnectList(list), FALSE);
        assert_eq!(DdeUninitialize(server), TRUE);
        assert_eq!(DdeUninitialize(client), TRUE);
        let log = TRACE.lock().unwrap();
        let connects: Vec<_> = log.iter().filter(|v| v.kind == XTYP_CONNECT).collect();
        assert_eq!(connects.len(), 1);
        assert_eq!(
            (connects[0].first, connects[0].second, connects[0].context),
            (topic, name, 1200)
        );
        assert!(log
            .iter()
            .any(|v| v.kind == XTYP_DISCONNECT && v.conv == server_conv));
    });
}

#[test]
fn dde_async_pause_resume_abandon_advise_and_reconnect() {
    with_guest(|va| unsafe {
        let server = service(va);
        let (id, name, topic, item) = client(va);
        let h = DdeConnect(id, name, topic, null());
        assert_ne!(h, 0);
        let server_h = SERVER_HANDLE.load(SeqCst);
        assert_eq!(DdeEnableCallback(server, server_h, 8), TRUE);
        let mut xid = 0;
        assert_eq!(
            DdeClientTransaction(null(), 0, h, item, 1, REQUEST, u32::MAX, &mut xid),
            1
        );
        assert_ne!(xid, 0);
        message::process_sent(&message::current_queue());
        assert_eq!(DdeEnableCallback(server, server_h, 2), TRUE);
        assert_eq!(DdeAbandonTransaction(id, h, xid), TRUE);
        assert_eq!(DdeEnableCallback(server, server_h, 2), FALSE);
        assert_eq!(DdeEnableCallback(server, server_h, 0), TRUE);
        BLOCK.store(true, SeqCst);
        assert_eq!(
            DdeClientTransaction(null(), 0, h, item, 1, REQUEST, u32::MAX, &mut xid),
            1
        );
        assert_eq!(DdeSetUserHandle(h, xid, 0xaa11bb22cc33dd44), TRUE);
        message::process_sent(&message::current_queue());
        assert_eq!(DdeEnableCallback(server, server_h, 2), TRUE);
        assert_eq!(DdeEnableCallback(server, server_h, 0), TRUE);
        message::process_sent(&message::current_queue());
        let completions = TRACE
            .lock()
            .unwrap()
            .iter()
            .filter(|v| v.kind == COMPLETE)
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].arg, xid as usize);
        assert_eq!(completions[0].data, b"answer\0");
        assert_eq!(DdeAbandonTransaction(id, h, xid), FALSE);
        assert_eq!(DdeGetLastError(id), DMLERR_UNFOUND_QUEUE_ID);
        assert_eq!(
            DdeClientTransaction(null(), 0, h, item, 1, ADVSTART, 1000, null_mut()),
            1
        );
        assert_eq!(DdePostAdvise(server, 0, 0), TRUE);
        message::process_sent(&message::current_queue());
        assert!(TRACE
            .lock()
            .unwrap()
            .iter()
            .any(|v| v.kind == ADVDATA && v.data == b"answer\0"));
        assert_eq!(DdeDisconnect(server_h), TRUE);
        let new = DdeReconnect(h);
        assert_ne!(new, 0);
        assert_ne!(new, h);
        assert_eq!(
            TRACE
                .lock()
                .unwrap()
                .iter()
                .filter(|v| v.kind == ADVSTART)
                .count(),
            2
        );
        assert_eq!(
            DdeClientTransaction(null(), 0, new, item, 1, ADVSTOP, 1000, null_mut()),
            1
        );
        assert_eq!(DdeDisconnect(new), TRUE);
        assert_eq!(DdeUninitialize(id), TRUE);
        assert_eq!(DdeUninitialize(server), TRUE);
    });
}

#[test]
fn dde_monitor_rechecks_subscriptions_on_owner_queue() {
    with_guest(|va| unsafe {
        use std::sync::mpsc;
        use std::time::Duration;
        let (ready, wait) = mpsc::sync_channel(1);
        let (stop, done) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let mut id = 0;
            assert_eq!(DdeInitializeW(&mut id, va, APPCLASS_MONITOR | MF_ERRORS, 0), 0);
            let q = message::current_queue();
            let handle = store().instances[&id].server;
            ready.send((q.tid, handle)).unwrap();
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                done.recv_timeout(Duration::from_millis(2))
            {
                message::process_sent(&q);
            }
            assert_eq!(DdeUninitialize(id), TRUE);
        });
        let (tid, server) = wait.recv().unwrap();
        let mut packet = [MF_ERRORS, (24 << 16) | 1, 24, DMLERR_BUSY, 42, 0, 123, 0];
        let send = |p: &[u32; 8]| win32u::NtUserEvent(p.as_ptr().cast());
        assert_eq!(send(&packet), 0);
        let mut flags = 0;
        assert_eq!(win32u::NtUserUpdateInstance(server as HANDLE, &mut flags, 0), 0);
        assert_eq!(flags & MF_ERRORS, 0);
        assert_eq!(send(&packet), 0);
        packet[1] &= !1;
        assert_eq!(send(&packet), DMLERR_INVALIDPARAMETER);
        stop.send(()).unwrap();
        worker.join().unwrap();
        assert_eq!(win32u::NtUserUpdateInstance(server as HANDLE, &mut flags, MF_ERRORS), DMLERR_INVALIDPARAMETER);
        let log = TRACE.lock().unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!((log[0].kind, log[0].tid), (XTYP_MONITOR, tid));
        assert_eq!(log[0].data, packet[2..].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
    });
}

#[test]
fn dde_cross_thread_callback_uses_owner_and_cancelled_work_drops_payload() {
    with_guest(|va| unsafe {
        use std::sync::mpsc;
        use std::time::Duration;
        let (ready, wait) = mpsc::sync_channel(1);
        let (stop, done) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let server = service(va);
            let q = message::current_queue();
            ready.send(q.tid).unwrap();
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                done.recv_timeout(Duration::from_millis(2))
            {
                message::process_sent(&q);
            }
            assert_eq!(DdeUninitialize(server), TRUE);
        });
        let target = wait.recv().unwrap();
        let (id, name, topic, item) = client(va);
        let h = DdeConnect(id, name, topic, null());
        assert_ne!(h, 0);
        let mut result = 123;
        let data = DdeClientTransaction(null(), 0, h, item, 1, REQUEST, 2500, &mut result);
        assert_ne!(data, 0);
        assert_eq!(result, 0);
        let mut payload = [0u8; 7];
        assert_eq!(DdeGetData(data, payload.as_mut_ptr(), 7, 0), 7);
        assert_eq!(&payload, b"answer\0");
        assert_eq!(DdeFreeDataHandle(data), TRUE);
        assert_eq!(
            DdeClientTransaction(b"push".as_ptr(), 4, h, item, 1, POKE, 2500, &mut result),
            1
        );
        assert_eq!(result, ACK);
        BLOCK.store(true, SeqCst);
        assert_eq!(
            DdeClientTransaction(null(), 0, h, item, 1, REQUEST, 30, &mut result),
            0
        );
        assert_eq!(DdeGetLastError(id), 0x4002);
        assert!(store().hub.transactions.no_pending_requests());
        assert_eq!(DdeDisconnect(h), TRUE);
        assert_eq!(DdeUninitialize(id), TRUE);
        stop.send(()).unwrap();
        worker.join().unwrap();
        let log = TRACE.lock().unwrap();
        assert!(log.iter().any(|v| v.kind == POKE && v.data == b"push"));
        assert!(log
            .iter()
            .filter(|v| matches!(v.kind, REQUEST | POKE | XTYP_CONNECT | XTYP_DISCONNECT))
            .all(|v| v.tid == target));
    });
}
