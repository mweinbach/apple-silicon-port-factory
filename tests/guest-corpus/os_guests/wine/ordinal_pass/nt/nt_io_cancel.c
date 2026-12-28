#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    union { LONG status; void *ptr; };
    ULONG_PTR info;
} iosb_t;

typedef void (WINAPI *io_apc_t)(void *, iosb_t *, ULONG);
typedef LONG (WINAPI *cancel_io_t)(HANDLE, iosb_t *);
typedef LONG (WINAPI *cancel_io_ex_t)(HANDLE, const void *, iosb_t *);
typedef LONG (WINAPI *cancel_sync_t)(HANDLE, const void *, iosb_t *);
typedef LONG (WINAPI *notify_dir_t)(HANDLE, HANDLE, io_apc_t, void *, iosb_t *, void *, ULONG, ULONG, BYTE);
typedef LONG (WINAPI *close_t)(HANDLE);

#define GET(type, fn) type fn = (type)(void *)GetProcAddress(nt, #fn); CHECK(fn)

static volatile LONG apc_hits;
static volatile ULONG_PTR apc_seen_ctx;
static volatile ULONG_PTR apc_seen_iosb;
static volatile ULONG apc_seen_reserved;

static void WINAPI notify_apc(void *ctx, iosb_t *iosb, ULONG reserved) {
    apc_hits++;
    apc_seen_ctx = (ULONG_PTR)ctx;
    apc_seen_iosb = (ULONG_PTR)iosb;
    apc_seen_reserved = reserved;
}

typedef struct {
    cancel_io_ex_t cancel_ex;
    HANDLE pipe;
    OVERLAPPED *ov;
    LONG status;
    iosb_t sb;
} pipe_cancel_ctx_t;

static DWORD WINAPI cancel_pipe_worker(void *arg) {
    pipe_cancel_ctx_t *c = (pipe_cancel_ctx_t *)arg;
    c->status = c->cancel_ex(c->pipe, c->ov, &c->sb);
    return 0;
}

typedef struct {
    HANDLE file;
    OVERLAPPED ov;
    BOOL ok;
    DWORD err;
} lock_worker_ctx_t;

static DWORD WINAPI lock_worker(void *arg) {
    lock_worker_ctx_t *c = (lock_worker_ctx_t *)arg;
    c->ok = LockFileEx(c->file, LOCKFILE_EXCLUSIVE_LOCK, 0, 16, 0, &c->ov);
    c->err = GetLastError();
    return 0;
}

typedef struct {
    HANDLE slot;
    BOOL ok;
    DWORD err;
} slot_worker_ctx_t;

static DWORD WINAPI slot_worker(void *arg) {
    slot_worker_ctx_t *c = (slot_worker_ctx_t *)arg;
    BYTE buf[16];
    DWORD got = 0;
    c->ok = ReadFile(c->slot, buf, sizeof(buf), &got, NULL);
    c->err = GetLastError();
    return 0;
}

static void wait_io_pending(HANDLE thr) {
    for (int i = 0; i < 3000; i++) {
        BOOL pending = FALSE;
        if (GetThreadIOPendingFlag(thr, &pending) && pending) return;
        Sleep(1);
    }
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    GET(cancel_io_t, NtCancelIoFile);
    GET(cancel_io_ex_t, NtCancelIoFileEx);
    GET(cancel_sync_t, NtCancelSynchronousIoFile);
    GET(notify_dir_t, NtNotifyChangeDirectoryFile);
    GET(close_t, NtClose);

    const ULONG filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_ATTRIBUTES | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_LAST_ACCESS
        | FILE_NOTIFY_CHANGE_CREATION | FILE_NOTIFY_CHANGE_SECURITY;

    iosb_t sb = { { 0x01234567 }, 0x12345678 };
    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ev != NULL);

    /* Validation checks for cancel and notify APIs. */
    CHECK((ULONG)NtCancelIoFile(ev, NULL) == 0xc0000005);
    CHECK((ULONG)NtCancelIoFile((HANDLE)(ULONG_PTR)0xdeadbeef, &sb) == 0xc0000008);
    CHECK(sb.status == 0x01234567 && sb.info == 0x12345678);
    CHECK((ULONG)NtCancelIoFileEx(ev, NULL, &sb) == 0xc0000024);
    CHECK((ULONG)NtCancelSynchronousIoFile((HANDLE)(ULONG_PTR)0xdeadbeef, NULL, &sb) == 0xc0000008);
    CHECK((ULONG)NtCancelSynchronousIoFile(GetCurrentProcess(), NULL, &sb) == 0xc0000024);
    CHECK((ULONG)NtCancelSynchronousIoFile(GetCurrentThread(), NULL, NULL) == 0xc0000005);
    CHECK((ULONG)NtCancelSynchronousIoFile(GetCurrentThread(), (const void *)(ULONG_PTR)0xdeadbeef, &sb) == 0xc0000225);
    CHECK((ULONG)sb.status == 0xc0000225 && sb.info == 0);
    CHECK((ULONG)NtNotifyChangeDirectoryFile(NULL, NULL, NULL, NULL, NULL, NULL, 0, 0, 0) == 0xc0000005);

    /* Directory change notifications: event, handle-event, ENUM_DIR, APC, selective cancel. */
    WCHAR root[MAX_PATH], dir[MAX_PATH], sub[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, root) != 0);
    CHECK(GetTempFileNameW(root, L"nci", 0, dir) != 0);
    CHECK(DeleteFileW(dir));
    CHECK(CreateDirectoryW(dir, NULL));
    wcscpy(sub, dir);
    wcscat(sub, L"\\hoo");

    HANDLE hdir = CreateFileW(dir, GENERIC_READ | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED, NULL);
    CHECK(hdir != INVALID_HANDLE_VALUE);

    sb.status = 0x01234567;
    sb.info = 0x12345678;
    CHECK((ULONG)NtNotifyChangeDirectoryFile(hdir, ev, NULL, NULL, &sb, NULL, 0, 0, 0) == 0xc000000d);
    CHECK((ULONG)NtNotifyChangeDirectoryFile(hdir, ev, NULL, NULL, &sb, NULL, 0, 0xffffffff, 0) == 0xc000000d);
    CHECK(sb.status == 0x01234567 && sb.info == 0x12345678);

    BYTE nbuf[512];
    memset(nbuf, 0, sizeof(nbuf));
    CHECK(NtNotifyChangeDirectoryFile(hdir, ev, NULL, NULL, &sb, nbuf, sizeof(nbuf), filter, 0) == 0x103);
    CHECK(sb.status == 0x01234567 && sb.info == 0x12345678);
    CHECK(WaitForSingleObject(ev, 20) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(hdir, 20) == WAIT_TIMEOUT);

    CHECK(CreateDirectoryW(sub, NULL));
    CHECK(WaitForSingleObject(ev, 3000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(hdir, 20) == WAIT_TIMEOUT);
    CHECK(sb.status == 0 && sb.info == 0x12);
    ULONG hdr[3];
    memcpy(hdr, nbuf, sizeof(hdr));
    CHECK(hdr[0] == 0 && hdr[1] == FILE_ACTION_ADDED && hdr[2] == 6);
    CHECK(memcmp(nbuf + 12, L"hoo", 6) == 0);

    /* NULL event + NULL/0 buffer -> signals hdir with STATUS_NOTIFY_ENUM_DIR. */
    sb.status = 1;
    sb.info = 1;
    CHECK(NtNotifyChangeDirectoryFile(hdir, NULL, NULL, NULL, &sb, NULL, 0, filter, 0) == 0x103);
    CHECK(WaitForSingleObject(hdir, 0) == WAIT_TIMEOUT);
    CHECK(RemoveDirectoryW(sub));
    CHECK(WaitForSingleObject(hdir, 3000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(hdir, 0) == WAIT_OBJECT_0);
    CHECK(sb.status == 0x10c && sb.info == 0);

    /* Multiple watches + native APC delivery on cancellation + selective Ex cancel. */
    iosb_t sb1 = { { 0x11111111 }, 0x22222222 };
    iosb_t sb2 = { { 0x33333333 }, 0x44444444 };
    iosb_t cancel_sb = { { 0x55555555 }, 0x66666666 };
    void *tag = (void *)(ULONG_PTR)0x123456789abcdef0ULL;
    apc_hits = 0;
    CHECK(NtNotifyChangeDirectoryFile(hdir, NULL, notify_apc, tag, &sb1, nbuf, sizeof(nbuf), filter, 0) == 0x103);
    CHECK(NtNotifyChangeDirectoryFile(hdir, NULL, NULL, NULL, &sb2, nbuf, sizeof(nbuf), filter, 0) == 0x103);
    CHECK(NtCancelIoFileEx(hdir, &sb1, &cancel_sb) == 0);
    CHECK(cancel_sb.status == 0 && cancel_sb.info == 0);
    CHECK((ULONG)sb1.status == 0xc0000120 && sb1.info == 0);
    CHECK(sb2.status == 0x33333333 && sb2.info == 0x44444444);
    CHECK(apc_hits == 0);
    CHECK(SleepEx(0, TRUE) == WAIT_IO_COMPLETION);
    CHECK(apc_hits == 1 && apc_seen_ctx == (ULONG_PTR)tag && apc_seen_iosb == (ULONG_PTR)&sb1 && apc_seen_reserved == 0);

    CHECK(NtCancelIoFile(hdir, &cancel_sb) == 0);
    CHECK((ULONG)sb2.status == 0xc0000120 && sb2.info == 0);
    CHECK(NtCancelIoFile(hdir, &cancel_sb) == 0);
    CHECK((ULONG)NtCancelIoFileEx(hdir, NULL, &cancel_sb) == 0xc0000225);
    CHECK((ULONG)cancel_sb.status == 0xc0000225 && cancel_sb.info == 0);
    CHECK(NtClose(hdir) == 0);

    /* Cross-thread NtCancelIoFileEx on pending overlapped pipe ReadFile. */
    HANDLE rd = NULL, wr = NULL;
    CHECK(CreatePipe(&rd, &wr, NULL, 0));
    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    ov.hEvent = ev;
    BYTE pbuf[8];
    CHECK(!ReadFile(rd, pbuf, sizeof(pbuf), NULL, &ov) && GetLastError() == ERROR_IO_PENDING);
    pipe_cancel_ctx_t pctx;
    memset(&pctx, 0, sizeof(pctx));
    pctx.cancel_ex = NtCancelIoFileEx;
    pctx.pipe = rd;
    pctx.ov = &ov;
    HANDLE t = CreateThread(NULL, 0, cancel_pipe_worker, &pctx, 0, NULL);
    CHECK(t != NULL);
    CHECK(WaitForSingleObject(t, 3000) == WAIT_OBJECT_0);
    CHECK(pctx.status == 0 && pctx.sb.status == 0 && pctx.sb.info == 0);
    CHECK(WaitForSingleObject(ev, 3000) == WAIT_OBJECT_0);
    DWORD got = 99;
    CHECK(!GetOverlappedResult(rd, &ov, &got, FALSE) && GetLastError() == ERROR_OPERATION_ABORTED && got == 0);
    CHECK(CloseHandle(t) && CloseHandle(rd) && CloseHandle(wr));

    /* NtCancelSynchronousIoFile on blocking LockFileEx with IOSB matching. */
    WCHAR lock_path[MAX_PATH];
    wcscpy(lock_path, dir);
    wcscat(lock_path, L"\\lock.bin");
    HANDLE hf1 = CreateFileW(lock_path, GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, CREATE_ALWAYS, 0, NULL);
    HANDLE hf2 = CreateFileW(lock_path, GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(hf1 != INVALID_HANDLE_VALUE && hf2 != INVALID_HANDLE_VALUE);
    OVERLAPPED hold_ov;
    memset(&hold_ov, 0, sizeof(hold_ov));
    CHECK(LockFileEx(hf1, LOCKFILE_EXCLUSIVE_LOCK, 0, 16, 0, &hold_ov));

    lock_worker_ctx_t lctx;
    memset(&lctx, 0, sizeof(lctx));
    lctx.file = hf2;
    HANDLE lt = CreateThread(NULL, 0, lock_worker, &lctx, 0, NULL);
    CHECK(lt != NULL);
    wait_io_pending(lt);
    CHECK((ULONG)NtCancelSynchronousIoFile(lt, &cancel_sb, &cancel_sb) == 0xc0000225);
    CHECK(NtCancelSynchronousIoFile(lt, &lctx.ov, &cancel_sb) == 0);
    CHECK(cancel_sb.status == 0 && cancel_sb.info == 0);
    CHECK(WaitForSingleObject(lt, 3000) == WAIT_OBJECT_0);
    CHECK(!lctx.ok && lctx.err == ERROR_OPERATION_ABORTED);
    CHECK(CloseHandle(lt));
    CHECK(UnlockFileEx(hf1, 0, 16, 0, &hold_ov));
    CHECK(CloseHandle(hf2) && CloseHandle(hf1));
    DeleteFileW(lock_path);
    RemoveDirectoryW(dir);

    /* NtCancelSynchronousIoFile on blocking mailslot ReadFile. */
    WCHAR slot_name[128] = L"\\\\.\\mailslot\\nt_io_cancel_guest_";
    DWORD pid = GetCurrentProcessId();
    size_t slen = wcslen(slot_name);
    for (int shift = 28; shift >= 0; shift -= 4) {
        DWORD nib = (pid >> shift) & 0xf;
        slot_name[slen++] = (WCHAR)(nib < 10 ? L'0' + nib : L'a' + (nib - 10));
    }
    slot_name[slen] = 0;
    HANDLE hslot = CreateMailslotW(slot_name, 0, MAILSLOT_WAIT_FOREVER, NULL);
    CHECK(hslot != INVALID_HANDLE_VALUE);
    slot_worker_ctx_t sctx;
    memset(&sctx, 0, sizeof(sctx));
    sctx.slot = hslot;
    HANDLE st = CreateThread(NULL, 0, slot_worker, &sctx, 0, NULL);
    CHECK(st != NULL);
    wait_io_pending(st);
    CHECK(NtCancelSynchronousIoFile(st, NULL, &cancel_sb) == 0);
    CHECK(cancel_sb.status == 0 && cancel_sb.info == 0);
    CHECK(WaitForSingleObject(st, 3000) == WAIT_OBJECT_0);
    CHECK(!sctx.ok && sctx.err == ERROR_OPERATION_ABORTED);
    CHECK(CloseHandle(st) && CloseHandle(hslot) && CloseHandle(ev));

    puts("PASS nt_io_cancel");
    return 0;
}
