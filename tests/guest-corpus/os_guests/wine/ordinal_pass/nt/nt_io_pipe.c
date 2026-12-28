#undef _WIN32_WINNT
#include "check.h"

typedef struct { USHORT len, max; WCHAR *buf; } ustr_t;
typedef struct { ULONG len; HANDLE root; ustr_t *name; ULONG flags; void *sd, *qos; } oa_t;
typedef struct { LONG status; ULONG pad; ULONG_PTR info; } iosb_t;

typedef LONG (WINAPI *create_pipe_t)(
    HANDLE *, ULONG, const void *, void *, ULONG, ULONG, ULONG,
    ULONG, ULONG, ULONG, ULONG, ULONG, ULONG, const LONGLONG *);
typedef LONG (WINAPI *create_slot_t)(
    HANDLE *, ULONG, const void *, void *, ULONG, ULONG, ULONG, const LONGLONG *);
typedef LONG (WINAPI *fsctl_t)(
    HANDLE, HANDLE, const void *, void *, void *, ULONG, const void *, ULONG, void *, ULONG);
typedef LONG (WINAPI *open_tok_t)(HANDLE, ULONG, BYTE, HANDLE *);
typedef LONG (WINAPI *close_t)(HANDLE);
typedef BOOL (WINAPI *revert_t)(void);

#define GET(mod, type, fn) type fn = (type)(void *)GetProcAddress(mod, #fn); CHECK(fn)

static const LONG ST_PENDING               = 0x00000103;
static const LONG ST_BUFFER_OVERFLOW       = (LONG)0x80000005u;
static const LONG ST_INFO_LENGTH_MISMATCH  = (LONG)0xC0000004u;
static const LONG ST_ACCESS_VIOLATION      = (LONG)0xC0000005u;
static const LONG ST_INVALID_HANDLE        = (LONG)0xC0000008u;
static const LONG ST_INVALID_PARAMETER     = (LONG)0xC000000Du;
static const LONG ST_INVALID_DEVICE_REQ    = (LONG)0xC0000010u;
static const LONG ST_ACCESS_DENIED         = (LONG)0xC0000022u;
static const LONG ST_BUFFER_TOO_SMALL      = (LONG)0xC0000023u;
static const LONG ST_OBJECT_NAME_NOT_FOUND = (LONG)0xC0000034u;
static const LONG ST_OBJECT_NAME_COLLISION = (LONG)0xC0000035u;
static const LONG ST_INSTANCE_NOT_AVAIL    = (LONG)0xC00000ABu;
static const LONG ST_INVALID_PIPE_STATE    = (LONG)0xC00000ADu;
static const LONG ST_ILLEGAL_FUNCTION      = (LONG)0xC00000AFu;
static const LONG ST_PIPE_DISCONNECTED     = (LONG)0xC00000B0u;
static const LONG ST_PIPE_CONNECTED        = (LONG)0xC00000B2u;
static const LONG ST_PIPE_LISTENING        = (LONG)0xC00000B3u;
static const LONG ST_INVALID_READ_MODE     = (LONG)0xC00000B4u;
static const LONG ST_NOT_SUPPORTED         = (LONG)0xC00000BBu;
static const LONG ST_NOT_A_REPARSE_POINT   = (LONG)0xC0000275u;

static const ULONG CTL_IS_VOLUME_MOUNTED = 0x00090028u;
static const ULONG CTL_GET_COMPRESSION   = 0x0009003Cu;
static const ULONG CTL_GET_OBJECT_ID     = 0x0009009Cu;
static const ULONG CTL_GET_REPARSE_POINT = 0x000900A8u;
static const ULONG CTL_SET_SPARSE        = 0x000900C4u;
static const ULONG CTL_PIPE_DISCONNECT   = 0x00110004u;
static const ULONG CTL_PIPE_LISTEN       = 0x00110008u;
static const ULONG CTL_PIPE_PEEK         = 0x0011400Cu;
static const ULONG CTL_PIPE_TRANSCEIVE   = 0x0011C017u;
static const ULONG CTL_PIPE_IMPERSONATE  = 0x0011001Cu;
static const ULONG CTL_PIPE_GET_ATTR     = 0x00110030u;

static void fill_unaligned_oa(BYTE *us_buf, BYTE *oa_buf, const WCHAR *text, ULONG flags) {
    ustr_t u;
    oa_t a;
    size_t n = wcslen(text);
    u.len = (USHORT)(n * 2);
    u.max = (USHORT)(n * 2);
    u.buf = (WCHAR *)text;
    memcpy(us_buf + 1, &u, sizeof(u));
    memset(&a, 0, sizeof(a));
    a.len = sizeof(a);
    a.name = (ustr_t *)(us_buf + 1);
    a.flags = flags;
    memcpy(oa_buf + 1, &a, sizeof(a));
}

static LONG read_iosb_status(const BYTE *buf) {
    LONG s;
    memcpy(&s, buf + 1, sizeof(s));
    return s;
}

static ULONG_PTR read_iosb_info(const BYTE *buf) {
    ULONG_PTR i;
    memcpy(&i, buf + 9, sizeof(i));
    return i;
}

typedef struct {
    HANDLE server;
    int ok;
} echo_ctx_t;

static DWORD WINAPI echo_worker(LPVOID arg) {
    echo_ctx_t *ctx = (echo_ctx_t *)arg;
    char buf[16];
    DWORD n = 0;
    if (!ReadFile(ctx->server, buf, sizeof(buf), &n, NULL)) return 1;
    if (n != 4 || memcmp(buf, "ping", 4) != 0) return 2;
    if (!WriteFile(ctx->server, "pong!", 5, &n, NULL) || n != 5) return 3;
    ctx->ok = 1;
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(nt && adv);
    GET(nt, create_pipe_t, NtCreateNamedPipeFile);
    GET(nt, create_slot_t, NtCreateMailslotFile);
    GET(nt, fsctl_t, NtFsControlFile);
    GET(nt, open_tok_t, NtOpenThreadToken);
    GET(nt, close_t, NtClose);
    GET(adv, revert_t, RevertToSelf);

    /* ---- 1. NtCreateNamedPipeFile: stack slots, dispositions, unaligned args ---- */
    const WCHAR *nt_pipe = L"\\Device\\NamedPipe\\NtIoPipeFixture";
    const WCHAR *win_pipe = L"\\\\.\\pipe\\NtIoPipeFixture";
    DWORD pid = GetCurrentProcessId();

    BYTE us_raw[sizeof(ustr_t) + 1], oa_raw[sizeof(oa_t) + 1];
    BYTE iosb_raw[sizeof(iosb_t) + 1], to_raw[sizeof(LONGLONG) + 1];
    fill_unaligned_oa(us_raw, oa_raw, nt_pipe, 0x40);
    LONGLONG rel_timeout = -500000LL;
    memcpy(to_raw + 1, &rel_timeout, sizeof(rel_timeout));

    HANDLE s1 = NULL, s2 = NULL, bad = NULL;
    CHECK(NtCreateNamedPipeFile(NULL, GENERIC_READ, oa_raw + 1, iosb_raw + 1,
          FILE_SHARE_READ | FILE_SHARE_WRITE, 2, 0, 1, 1, 0, 2, 1024, 2048,
          (const LONGLONG *)(to_raw + 1)) == ST_ACCESS_VIOLATION);
    CHECK(NtCreateNamedPipeFile(&bad, GENERIC_READ, NULL, iosb_raw + 1,
          FILE_SHARE_READ | FILE_SHARE_WRITE, 2, 0, 1, 1, 0, 2, 1024, 2048,
          (const LONGLONG *)(to_raw + 1)) == ST_INVALID_PARAMETER);
    CHECK(NtCreateNamedPipeFile(&bad, GENERIC_READ | GENERIC_WRITE, oa_raw + 1, iosb_raw + 1,
          0, 2, 0, 1, 1, 0, 2, 1024, 2048,
          (const LONGLONG *)(to_raw + 1)) == ST_INVALID_PARAMETER);
    CHECK(NtCreateNamedPipeFile(&bad, GENERIC_READ | GENERIC_WRITE, oa_raw + 1, iosb_raw + 1,
          FILE_SHARE_READ | FILE_SHARE_WRITE, 1 /* FILE_OPEN */, 0, 1, 1, 0, 2, 1024, 2048,
          (const LONGLONG *)(to_raw + 1)) == ST_OBJECT_NAME_NOT_FOUND);

    /* Create overlapped message-mode duplex server with max_instances=2, in=1024, out=2048 */
    CHECK(NtCreateNamedPipeFile(&s1, GENERIC_READ | GENERIC_WRITE, oa_raw + 1, iosb_raw + 1,
          FILE_SHARE_READ | FILE_SHARE_WRITE, 2 /* FILE_CREATE */, 0 /* overlapped */,
          1 /* message type */, 1 /* message read */, 0 /* blocking */,
          2 /* max_inst */, 1024 /* in */, 2048 /* out */,
          (const LONGLONG *)(to_raw + 1)) == 0);
    CHECK(s1 && read_iosb_status(iosb_raw) == 0 && read_iosb_info(iosb_raw) == 2 /* FILE_CREATED */);

    DWORD pflags = 0, pout = 0, pin = 0, pmax = 0;
    CHECK(GetNamedPipeInfo(s1, &pflags, &pout, &pin, &pmax));
    CHECK(pflags == (PIPE_SERVER_END | PIPE_TYPE_MESSAGE));
    CHECK(pout == 2048 && pin == 1024 && pmax == 2);

    CHECK(NtCreateNamedPipeFile(&bad, GENERIC_READ | GENERIC_WRITE, oa_raw + 1, iosb_raw + 1,
          FILE_SHARE_READ | FILE_SHARE_WRITE, 2 /* FILE_CREATE */, 0,
          1, 1, 0, 2, 1024, 2048, (const LONGLONG *)(to_raw + 1)) == ST_ACCESS_DENIED);
    CHECK(NtCreateNamedPipeFile(&s2, GENERIC_READ | GENERIC_WRITE, oa_raw + 1, iosb_raw + 1,
          FILE_SHARE_READ | FILE_SHARE_WRITE, 1 /* FILE_OPEN */, 0x20 /* sync */,
          1, 1, 0, 2, 1024, 2048, (const LONGLONG *)(to_raw + 1)) == 0);
    CHECK(s2 && read_iosb_info(iosb_raw) == 1 /* FILE_OPENED */);
    CHECK(NtCreateNamedPipeFile(&bad, GENERIC_READ | GENERIC_WRITE, oa_raw + 1, iosb_raw + 1,
          FILE_SHARE_READ | FILE_SHARE_WRITE, 3 /* FILE_OPEN_IF */, 0,
          1, 1, 0, 2, 1024, 2048, (const LONGLONG *)(to_raw + 1)) == ST_INSTANCE_NOT_AVAIL);
    CHECK(NtClose(s2) == 0);

    /* ---- 2. NtFsControlFile on named pipe ---- */
    BYTE peek_raw[49];
    CHECK(NtFsControlFile(s1, NULL, NULL, NULL, iosb_raw + 1, CTL_PIPE_PEEK,
          NULL, 0, peek_raw + 1, 12) == ST_INFO_LENGTH_MISMATCH);
    CHECK(NtFsControlFile(s1, NULL, NULL, NULL, iosb_raw + 1, CTL_PIPE_PEEK,
          NULL, 0, peek_raw + 1, 48) == ST_INVALID_PIPE_STATE);
    CHECK(NtFsControlFile(s1, NULL, NULL, NULL, iosb_raw + 1, CTL_PIPE_DISCONNECT,
          NULL, 0, NULL, 0) == ST_PIPE_LISTENING);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev);
    CHECK(NtFsControlFile(s1, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_LISTEN,
          NULL, 0, NULL, 0) == ST_PENDING);
    HANDLE client = CreateFileW(win_pipe, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(client != INVALID_HANDLE_VALUE);
    CHECK(WaitForSingleObject(ev, 5000) == WAIT_OBJECT_0);
    CHECK(read_iosb_status(iosb_raw) == 0 && read_iosb_info(iosb_raw) == 0);

    CHECK(NtFsControlFile(s1, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_LISTEN,
          NULL, 0, NULL, 0) == ST_PIPE_CONNECTED);
    CHECK(NtFsControlFile(client, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_LISTEN,
          NULL, 0, NULL, 0) == ST_ILLEGAL_FUNCTION);

    /* Connection attributes */
    BYTE pid_raw[5];
    DWORD got_pid = 0;
    CHECK(NtFsControlFile(s1, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_GET_ATTR,
          "ClientProcessId", 16, pid_raw + 1, 4) == 0);
    memcpy(&got_pid, pid_raw + 1, 4);
    CHECK(got_pid == pid && read_iosb_info(iosb_raw) == 4);
    CHECK(NtFsControlFile(client, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_GET_ATTR,
          "ServerProcessId", 16, pid_raw + 1, 4) == 0);
    memcpy(&got_pid, pid_raw + 1, 4);
    CHECK(got_pid == pid);
    CHECK(NtFsControlFile(client, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_GET_ATTR,
          "Bogus", 6, pid_raw + 1, 4) == ST_ILLEGAL_FUNCTION);

    /* Peek truncated message -> STATUS_BUFFER_OVERFLOW, then full -> STATUS_SUCCESS */
    DWORD io_n = 0;
    CHECK(WriteFile(client, "abcdef", 6, &io_n, NULL) && io_n == 6);
    CHECK(NtFsControlFile(s1, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_PEEK,
          NULL, 0, peek_raw + 1, 20) == ST_BUFFER_OVERFLOW);
    ULONG hdr[4];
    memcpy(hdr, peek_raw + 1, sizeof(hdr));
    CHECK(hdr[0] == 3 && hdr[1] == 6 && hdr[3] == 6);
    CHECK(read_iosb_info(iosb_raw) == 20 && memcmp(peek_raw + 17, "abcd", 4) == 0);
    CHECK(NtFsControlFile(s1, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_PEEK,
          NULL, 0, peek_raw + 1, 32) == 0);
    CHECK(read_iosb_info(iosb_raw) == 22 && memcmp(peek_raw + 17, "abcdef", 6) == 0);
    char drain[16];
    CHECK(ReadFile(s1, drain, sizeof(drain), &io_n, NULL) && io_n == 6);

    /* Transceive: byte mode rejected, message mode round-trips via worker thread */
    BYTE rep_raw[17];
    CHECK(NtFsControlFile(client, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_TRANSCEIVE,
          "ping", 4, rep_raw + 1, 16) == ST_INVALID_READ_MODE);
    DWORD rmode = PIPE_READMODE_MESSAGE;
    CHECK(SetNamedPipeHandleState(client, &rmode, NULL, NULL));
    echo_ctx_t ectx = { s1, 0 };
    HANDLE th = CreateThread(NULL, 0, echo_worker, &ectx, 0, NULL);
    CHECK(th);
    CHECK(NtFsControlFile(client, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_TRANSCEIVE,
          "ping", 4, rep_raw + 1, 16) == 0);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0 && ectx.ok);
    CHECK(CloseHandle(th));
    CHECK(read_iosb_info(iosb_raw) == 5 && memcmp(rep_raw + 1, "pong!", 5) == 0);

    /* Impersonate + Disconnect */
    CHECK(NtFsControlFile(s1, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_IMPERSONATE,
          NULL, 0, NULL, 0) == 0);
    HANDLE tok = NULL;
    CHECK(NtOpenThreadToken(GetCurrentThread(), 0x0008, 1, &tok) == 0 && tok);
    CHECK(NtClose(tok) == 0 && RevertToSelf());
    CHECK(NtFsControlFile(s1, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_DISCONNECT,
          NULL, 0, NULL, 0) == 0);
    CHECK(NtFsControlFile(client, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_PEEK,
          NULL, 0, peek_raw + 1, 32) == ST_PIPE_DISCONNECTED);
    CHECK(NtClose(client) == 0 && NtClose(s1) == 0);

    /* ---- 3. NtCreateMailslotFile + Win32 writer round-trip ---- */
    const WCHAR *nt_slot = L"\\??\\mailslot\\NtIoSlotFixture";
    const WCHAR *win_slot = L"\\\\.\\mailslot\\NtIoSlotFixture";
    fill_unaligned_oa(us_raw, oa_raw, nt_slot, 0x40);

    HANDLE slot = NULL;
    CHECK(NtCreateMailslotFile(&slot, GENERIC_READ, oa_raw + 1, iosb_raw + 1, 0, 0, 64, NULL) == 0);
    CHECK(slot && read_iosb_info(iosb_raw) == 2 /* FILE_CREATED */);
    CHECK(NtCreateMailslotFile(&bad, GENERIC_READ, oa_raw + 1, iosb_raw + 1, 0, 0, 64, NULL) == ST_OBJECT_NAME_COLLISION);

    DWORD smax = 0, snext = 0, scnt = 0, swait = 0;
    CHECK(GetMailslotInfo(slot, &smax, &snext, &scnt, &swait));
    CHECK(smax == 64 && snext == (DWORD)-1 && scnt == 0 && swait == (DWORD)-1);
    CHECK(NtFsControlFile(slot, ev, NULL, NULL, iosb_raw + 1, CTL_PIPE_PEEK,
          NULL, 0, peek_raw + 1, 32) == ST_INVALID_DEVICE_REQ);

    HANDLE writer = CreateFileW(win_slot, GENERIC_WRITE, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(writer != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(writer, "slot!", 5, &io_n, NULL) && io_n == 5);
    CHECK(GetMailslotInfo(slot, NULL, &snext, &scnt, NULL) && snext == 5 && scnt == 1);
    char sbuf[16];
    CHECK(ReadFile(slot, sbuf, sizeof(sbuf), &io_n, NULL) && io_n == 5 && memcmp(sbuf, "slot!", 5) == 0);
    CHECK(NtClose(writer) == 0 && NtClose(slot) == 0);

    /* ---- 4. NtFsControlFile on real disk file ---- */
    WCHAR tmp_dir[MAX_PATH], tmp_file[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH - 32, tmp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 32);
    wcscpy(tmp_file, tmp_dir);
    wcscat(tmp_file, L"nt_io_pipe_fixture.bin");
    HANDLE df = CreateFileW(tmp_file, GENERIC_READ | GENERIC_WRITE,
                            FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(df != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(df, "hello-fsctl", 11, &io_n, NULL) && io_n == 11);

    /* Unknown FSCTL resets event and leaves IOSB untouched; invalid event -> INVALID_HANDLE; APC -> NOT_SUPPORTED */
    memset(iosb_raw, 0x55, sizeof(iosb_raw));
    CHECK(SetEvent(ev));
    CHECK(NtFsControlFile(df, ev, NULL, NULL, iosb_raw + 1, 0xDEADBEEFu,
          NULL, 0, NULL, 0) == ST_INVALID_DEVICE_REQ);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);
    CHECK(read_iosb_status(iosb_raw) == 0x55555555);
    CHECK(NtFsControlFile(df, (HANDLE)(ULONG_PTR)0xDEADBEEFu, NULL, NULL, iosb_raw + 1, 0xDEADBEEFu,
          NULL, 0, NULL, 0) == ST_INVALID_HANDLE);
    CHECK(SetEvent(ev));
    CHECK(NtFsControlFile(df, ev, (const void *)(ULONG_PTR)0x1000u, NULL, iosb_raw + 1,
          CTL_IS_VOLUME_MOUNTED, NULL, 0, NULL, 0) == ST_NOT_SUPPORTED);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);

    BYTE oid_raw[65];
    memset(oid_raw, 0xCC, sizeof(oid_raw));
    CHECK(NtFsControlFile(df, ev, NULL, NULL, iosb_raw + 1, CTL_GET_OBJECT_ID,
          NULL, 0, oid_raw + 1, 32) == ST_BUFFER_TOO_SMALL);
    CHECK(NtFsControlFile(df, ev, NULL, NULL, iosb_raw + 1, CTL_GET_OBJECT_ID,
          NULL, 0, oid_raw + 1, 64) == 0);
    CHECK(read_iosb_info(iosb_raw) == 64 && WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    int nonzero = 0;
    for (int i = 1; i <= 16; ++i) nonzero |= (oid_raw[i] != 0);
    CHECK(nonzero);

    BYTE comp_raw[3] = { 0xFF, 0xFF, 0xFF };
    CHECK(NtFsControlFile(df, ev, NULL, NULL, iosb_raw + 1, CTL_GET_COMPRESSION,
          NULL, 0, comp_raw + 1, 2) == 0);
    CHECK(comp_raw[1] == 0 && comp_raw[2] == 0 && read_iosb_info(iosb_raw) == 2);
    CHECK(NtFsControlFile(df, ev, NULL, NULL, iosb_raw + 1, CTL_SET_SPARSE,
          NULL, 0, NULL, 0) == 0);
    CHECK(NtFsControlFile(df, ev, NULL, NULL, iosb_raw + 1, CTL_IS_VOLUME_MOUNTED,
          NULL, 0, NULL, 0) == 0);
    CHECK(NtFsControlFile(df, ev, NULL, NULL, iosb_raw + 1, CTL_GET_REPARSE_POINT,
          NULL, 0, oid_raw + 1, 64) == ST_NOT_A_REPARSE_POINT);

    CHECK(NtClose(df) == 0 && NtClose(ev) == 0);
    DeleteFileW(tmp_file);
    puts("PASS nt_io_pipe");
    return 0;
}
