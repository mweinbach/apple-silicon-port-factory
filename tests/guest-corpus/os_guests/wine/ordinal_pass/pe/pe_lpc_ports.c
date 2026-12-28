// Guest-local Win64 LPC. The server sees declared data only while the
// request is outstanding. This client and server share one guest process.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define NT(fn, ...) static LONG (WINAPI *p##fn)(__VA_ARGS__)
#define GET(fn) do { p##fn = (void *)GetProcAddress(ntdll, #fn); CHECK(p##fn); } while (0)
#define STATUS(n) ((LONG)0x##n)
typedef struct { USHORT len, max; WCHAR *text; } Name;
typedef struct { ULONG len; HANDLE root; Name *name; ULONG flags; void *sd, *qos; } Attr;
typedef struct {
    USHORT len, total, kind, info;
    ULONG_PTR pid, tid;
    ULONG id;
    ULONG_PTR view;
    BYTE data[8];
    ULONG count;
    void *base;
    ULONG size;
} Msg;
_Static_assert(sizeof(Msg) == 72 && offsetof(Msg, data) == 40 && offsetof(Msg, base) == 56, "LPC frame");
_Static_assert(sizeof(Attr) == 48 && sizeof(Name) == 16, "NT descriptor");

NT(NtCreatePort, HANDLE *, Attr *, ULONG, ULONG, ULONG);
NT(NtConnectPort, HANDLE *, Name *, void *, void *, void *, ULONG *, void *, ULONG *);
NT(NtSecureConnectPort, HANDLE *, Name *, void *, void *, void *, void *, ULONG *, void *, ULONG *);
NT(NtListenPort, HANDLE, Msg *);
NT(NtAcceptConnectPort, HANDLE *, ULONG_PTR, Msg *, BOOLEAN, void *, void *);
NT(NtCompleteConnectPort, HANDLE);
NT(NtRegisterThreadTerminatePort, HANDLE);
NT(NtRequestWaitReplyPort, HANDLE, Msg *, Msg *);
NT(NtReplyWaitReceivePort, HANDLE, ULONG_PTR *, Msg *, Msg *);
NT(NtReplyWaitReceivePortEx, HANDLE, ULONG_PTR *, Msg *, Msg *, LONGLONG *);
NT(NtReplyPort, HANDLE, Msg *);
NT(NtReadRequestData, HANDLE, Msg *, ULONG, void *, SIZE_T, SIZE_T *);
NT(NtWriteRequestData, HANDLE, Msg *, ULONG, const void *, SIZE_T, SIZE_T *);
NT(NtImpersonateClientOfPort, HANDLE, Msg *);

static WCHAR path[] = L"\\BaseNamedObjects\\PeLocalLpc";
static Name name = {sizeof(path) - 2, sizeof(path), path};
static SECURITY_QUALITY_OF_SERVICE qos = {sizeof(qos), SecurityImpersonation, 0, 0};
static HANDLE client;

static DWORD WINAPI call_server(void *unused) {
    (void)unused;
    char data[] = "ping";
    ULONG n = 4, limit = 0;
    CHECK(pNtConnectPort(&client, &name, &qos, NULL, NULL, &limit, data, &n) == 0);
    CHECK(client && limit == sizeof(Msg) && n == 4 && !memcmp(data, "pong", 4));
    CHECK(pNtRegisterThreadTerminatePort(client) == 0);

    char storage[] = "~orig!";
    Msg request = {.len = 32, .total = sizeof(Msg), .info = 48,
                   .count = 1, .base = storage + 1, .size = 4};
    memcpy(request.data, "live", 4);
    Msg copy = request, response;
    memset(&response, 0xa5, sizeof(response));
    CHECK(pNtRequestWaitReplyPort(client, &request, &response) == 0);
    CHECK(!memcmp(&request, &copy, sizeof(copy)) && !memcmp(storage, "~edit!", 6));
    CHECK(response.kind == 2 && response.total == 44 && response.len == 4);
    CHECK(!memcmp(response.data, "done", 4) && response.data[4] == 0xa5);
    return 0;
}

static DWORD WINAPI refused(void *unused) {
    (void)unused;
    HANDLE h = (HANDLE)7;
    LONG status = pNtSecureConnectPort(&h, &name, &qos, NULL, NULL, NULL, NULL, NULL, NULL);
    CHECK(status == STATUS(c0000041) && h == (HANDLE)7);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ntdll = LoadLibraryA("ntdll.dll");
    CHECK(ntdll);
    GET(NtCreatePort); GET(NtConnectPort); GET(NtSecureConnectPort); GET(NtListenPort);
    GET(NtAcceptConnectPort); GET(NtCompleteConnectPort); GET(NtRegisterThreadTerminatePort);
    GET(NtRequestWaitReplyPort); GET(NtReplyWaitReceivePort); GET(NtReplyWaitReceivePortEx);
    GET(NtReplyPort); GET(NtReadRequestData); GET(NtWriteRequestData); GET(NtImpersonateClientOfPort);
    Attr oa = {.len = sizeof(oa), .name = &name, .flags = 0x40};
    HANDLE listener = (HANDLE)7, server = NULL;
    CHECK(pNtCreatePort(&listener, &oa, 129, sizeof(Msg), 0) == STATUS(c00000f1));
    CHECK(listener == (HANDLE)7);
    CHECK(pNtSecureConnectPort(&listener, &name, &qos, NULL, &oa, NULL, NULL, NULL, NULL) == STATUS(c00000bb));
    CHECK(listener == (HANDLE)7);
    CHECK(pNtCreatePort(&listener, &oa, 8, sizeof(Msg), 0) == 0 && listener);
    Msg msg;
    memset(&msg, 0x55, sizeof(msg));
    ULONG_PTR ctx = 17, tag = 0x9876543210001234ull;
    LONGLONG zero = 0, timeout = -100000000;
    CHECK(pNtReplyWaitReceivePortEx(listener, &ctx, NULL, &msg, &zero) == STATUS(102));
    CHECK(ctx == 17 && msg.total == 0x5555);
    CHECK(pNtListenPort(NULL, &msg) == STATUS(c0000008));

    DWORD tid, result;
    HANDLE thread = CreateThread(NULL, 0, call_server, NULL, 0, &tid);
    CHECK(thread && pNtReplyWaitReceivePortEx(listener, &ctx, NULL, &msg, &timeout) == 0);
    CHECK(ctx == 0 && msg.kind == 10 && msg.tid == tid && msg.pid == GetCurrentProcessId());
    CHECK(msg.len == 4 && msg.total == 44 && !memcmp(msg.data, "ping", 4));
    memcpy(msg.data, "pong", 4);
    CHECK(pNtAcceptConnectPort(&server, tag, &msg, TRUE, NULL, NULL) == 0 && server);
    CHECK(pNtCompleteConnectPort(server) == 0);
    CHECK(pNtReplyWaitReceivePortEx(listener, &ctx, NULL, &msg, &timeout) == 0);
    CHECK(ctx == tag && msg.kind == 1 && msg.tid == tid && msg.id && msg.info == 48);
    CHECK(msg.total == sizeof(Msg) && !memcmp(msg.data, "live", 4));
    CHECK(pNtImpersonateClientOfPort(server, &msg) == STATUS(c000010d));
    char buffer[] = "~----!";
    SIZE_T count = 0x123456789abcdef0ull;
    CHECK(pNtReadRequestData(server, &msg, 1, buffer + 1, 4, &count) == STATUS(c000000d));
    CHECK(pNtWriteRequestData(server, &msg, 0, "large", 5, &count) == STATUS(c000000d));
    CHECK(!memcmp(buffer, "~----!", 6) && count == 0x123456789abcdef0ull);
    msg.base = NULL; // Receiver edits cannot redirect a transfer.
    CHECK(pNtReadRequestData(listener, &msg, 0, buffer + 1, 4, &count) == 0);
    CHECK(count == 4 && !memcmp(buffer, "~orig!", 6));
    CHECK(pNtWriteRequestData(server, &msg, 0, "edit", 4, NULL) == 0);
    Msg reply = msg;
    reply.total = 44; reply.len = 4; reply.info = 0;
    memcpy(reply.data, "done", 4);
    reply.tid++;
    CHECK(pNtReplyPort(server, &reply) == STATUS(c000021f));
    reply.tid--;
    CHECK(pNtReplyWaitReceivePortEx(listener, &ctx, &reply, &msg, &timeout) == 0);
    CHECK(ctx == tag && msg.kind == 6 && msg.tid == tid && msg.len == 8);
    CHECK(WaitForSingleObject(thread, 10000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(thread, &result) && result == 0 && CloseHandle(thread));
    CHECK(pNtReplyPort(server, &reply) == STATUS(c000021f));
    CHECK(pNtReadRequestData(listener, &reply, 0, buffer, 1, NULL) == STATUS(c000021f));
    CHECK(CloseHandle(client));
    CHECK(pNtReplyWaitReceivePort(server, &ctx, NULL, &msg) == 0 && msg.kind == 5);
    CHECK(CloseHandle(server));

    thread = CreateThread(NULL, 0, refused, NULL, 0, NULL);
    CHECK(thread && pNtReplyWaitReceivePortEx(listener, &ctx, NULL, &msg, &timeout) == 0);
    CHECK(msg.kind == 10 && msg.len == 0);
    server = (HANDLE)9;
    CHECK(pNtAcceptConnectPort(&server, 0, &msg, FALSE, NULL, NULL) == 0 && server == (HANDLE)9);
    CHECK(WaitForSingleObject(thread, 10000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(thread, &result) && result == 0 && CloseHandle(thread));
    CHECK(CloseHandle(listener) && FreeLibrary(ntdll));
    puts("PASS pe_lpc_ports");
    return 0;
}
