// Check the Win64 layout, waitability, short receives and per-connection
// context on guest-local ALPC ports. No host service is contacted.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define NT(fn, ...) static LONG (WINAPI *p##fn)(__VA_ARGS__)
#define GET(fn) do { p##fn = (void *)GetProcAddress(ntdll, #fn); CHECK(p##fn); } while (0)
#define STATUS(n) ((LONG)0x##n)
typedef struct { USHORT len, max; WCHAR *text; } Name;
typedef struct { ULONG len; HANDLE root; Name *name; ULONG flags; void *sd, *qos; } Attr;
typedef struct {
    ULONG flags;
    SECURITY_QUALITY_OF_SERVICE qos;
    SIZE_T max, bandwidth, quota, section, view, all_views;
    ULONG types, reserved;
} Config;
typedef struct {
    USHORT len, total, kind, info;
    ULONG_PTR pid, tid;
    ULONG id;
    ULONG_PTR view;
    char data[8];
} Msg;
typedef struct {
    ULONG allocated, valid;
    ULONG_PTR port, message;
    ULONG sequence, id, callback;
} Context;
_Static_assert(sizeof(Msg) == 48 && offsetof(Msg, data) == 40, "ALPC frame");
_Static_assert(sizeof(Config) == 72 && offsetof(Config, max) == 16, "port attributes");
_Static_assert(sizeof(Context) == 40 && offsetof(Context, id) == 28, "message attributes");

NT(NtAlpcCreatePort, HANDLE *, Attr *, Config *);
NT(NtAlpcConnectPort, HANDLE *, Name *, Attr *, Config *, ULONG, void *, Msg *, SIZE_T *, Context *, Context *, LONGLONG *);
NT(NtAlpcAcceptConnectPort, HANDLE *, HANDLE, ULONG, Attr *, Config *, ULONG_PTR, Msg *, Context *, BOOLEAN);
NT(NtAlpcSendWaitReceivePort, HANDLE, ULONG, Msg *, Context *, Msg *, SIZE_T *, Context *, LONGLONG *);
NT(NtAlpcDisconnectPort, HANDLE, ULONG);
NT(NtAlpcImpersonateClientOfPort, HANDLE, Msg *, ULONG_PTR);
NT(NtQueryObject, HANDLE, ULONG, void *, ULONG, ULONG *);

static WCHAR path[] = L"\\BaseNamedObjects\\PeLocalAlpc";
static Name name = {sizeof(path) - 2, sizeof(path), path};
static LONGLONG timeout = -100000000;
static HANDLE client;

static DWORD WINAPI call_server(void *unused) {
    (void)unused;
    Msg msg = {.len = 4, .total = 44, .data = "call"};
    SIZE_T n = sizeof(msg);
    CHECK(pNtAlpcConnectPort(&client, &name, NULL, NULL, 0, NULL, &msg, &n, NULL, NULL, &timeout) == 0);
    CHECK(client && n == 44 && msg.len == 4 && !memcmp(msg.data, "open", 4));
    Msg send = {.len = 4, .total = 44, .data = "note"};
    CHECK(pNtAlpcSendWaitReceivePort(client, 0, &send, NULL, NULL, NULL, NULL, NULL) == 0);
    memcpy(send.data, "ping", 4);
    n = sizeof(msg);
    CHECK(pNtAlpcSendWaitReceivePort(client, 0x20000, &send, NULL, &msg, &n, NULL, &timeout) == 0);
    CHECK(n == 44 && msg.len == 4 && (msg.kind & 0xff) == 2 && !memcmp(msg.data, "pong", 4));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ntdll = LoadLibraryA("ntdll.dll");
    CHECK(ntdll);
    GET(NtAlpcCreatePort); GET(NtAlpcConnectPort); GET(NtAlpcAcceptConnectPort);
    GET(NtAlpcSendWaitReceivePort); GET(NtAlpcDisconnectPort); GET(NtAlpcImpersonateClientOfPort);
    GET(NtQueryObject);
    Attr oa = {.len = sizeof(oa), .name = &name, .flags = 0x40};
    Config config = {.flags = 0x100000, .max = 512};
    HANDLE listener = (HANDLE)9, server = NULL, other = (HANDLE)7;
    CHECK(pNtAlpcCreatePort(&listener, &oa, &config) == STATUS(c000000d) && !listener);
    config.flags = 0x40000; // waitable
    CHECK(pNtAlpcCreatePort(&listener, &oa, &config) == 0 && listener);
    CHECK(pNtAlpcCreatePort(&other, &oa, NULL) == STATUS(c0000035) && !other);
    ULONG storage[256], used = 0;
    Name *value = (void *)storage;
    CHECK(pNtQueryObject(listener, 0, storage, sizeof(storage), &used) == 0);
    CHECK(storage[0] == 0 && storage[1] == 0x1f0001);
    CHECK(pNtQueryObject(listener, 1, storage, sizeof(storage), &used) == 0);
    CHECK(value->len == name.len && !memcmp(value->text, path, name.len));
    CHECK(pNtQueryObject(listener, 2, storage, sizeof(storage), &used) == 0);
    CHECK(value->len == 18 && !memcmp(value->text, L"ALPC Port", value->len));

    LONGLONG zero = 0;
    other = (HANDLE)7;
    CHECK(pNtAlpcConnectPort(&other, &name, NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, &zero) == STATUS(102));
    CHECK(other == (HANDLE)7 && WaitForSingleObject(listener, 0) == WAIT_TIMEOUT);
    DWORD tid, result;
    HANDLE thread = CreateThread(NULL, 0, call_server, NULL, 0, &tid);
    CHECK(thread && WaitForSingleObject(listener, 10000) == WAIT_OBJECT_0);
    Msg msg;
    memset(&msg, 0x55, sizeof(msg));
    Context attr = {.allocated = 0x20000000, .valid = 0x55555555};
    SIZE_T n = 39;
    CHECK(pNtAlpcSendWaitReceivePort(listener, 0, NULL, NULL, &msg, &n, &attr, &timeout) == STATUS(c0000023));
    CHECK(n == 44 && msg.total == 0x5555 && attr.valid == 0x55555555);
    CHECK(WaitForSingleObject(listener, 0) == WAIT_OBJECT_0);
    CHECK(pNtAlpcSendWaitReceivePort(listener, 0, NULL, NULL, &msg, &n, &attr, &timeout) == 0);
    CHECK(msg.tid == tid && (msg.kind & 0xff) == 10 && msg.id && !memcmp(msg.data, "call", 4));
    CHECK(attr.valid == attr.allocated && attr.port == 0 && attr.id == msg.id);
    CHECK(WaitForSingleObject(listener, 0) == WAIT_TIMEOUT);
    const ULONG_PTR tag = 0x9876543210001234ull;
    memcpy(msg.data, "open", 4);
    CHECK(pNtAlpcAcceptConnectPort(&server, listener, 0, NULL, NULL, tag, &msg, NULL, TRUE) == 0 && server);

    n = sizeof(msg);
    CHECK(pNtAlpcSendWaitReceivePort(listener, 0, NULL, NULL, &msg, &n, &attr, &timeout) == 0);
    CHECK(n == 44 && attr.id == msg.id && attr.port == tag && (msg.kind & 0xff) == 3);
    CHECK(!memcmp(msg.data, "note", 4));
    ULONG datagram_id = msg.id;
    CHECK(pNtAlpcSendWaitReceivePort(server, 1, &msg, NULL, NULL, NULL, NULL, NULL) == STATUS(c000021f));
    n = sizeof(msg);
    CHECK(pNtAlpcSendWaitReceivePort(server, 0, NULL, NULL, &msg, &n, &attr, &timeout) == 0);
    CHECK(n == 44 && attr.id == msg.id && attr.port == tag && (msg.kind & 0xff) == 1);
    CHECK(msg.id != datagram_id && msg.tid == tid && !memcmp(msg.data, "ping", 4));
    CHECK(pNtAlpcImpersonateClientOfPort(server, &msg, 0) == STATUS(c000010d));
    memcpy(msg.data, "pong", 4);
    CHECK(pNtAlpcSendWaitReceivePort(server, 1, &msg, NULL, NULL, NULL, NULL, NULL) == 0);
    CHECK(WaitForSingleObject(thread, 10000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(thread, &result) && result == 0 && CloseHandle(thread));
    CHECK(pNtAlpcSendWaitReceivePort(server, 1, &msg, NULL, NULL, NULL, NULL, NULL) == STATUS(c000021f));
    CHECK(pNtAlpcDisconnectPort(client, 1) == STATUS(c000000d));
    CHECK(pNtAlpcDisconnectPort(client, 0) == 0);
    CHECK(pNtAlpcDisconnectPort(client, 0) == STATUS(c0000037));
    n = sizeof(msg);
    CHECK(pNtAlpcSendWaitReceivePort(server, 0, NULL, NULL, &msg, &n, &attr, &timeout) == 0);
    CHECK((msg.kind & 0xff) == 5 && attr.port == tag);
    CHECK(pNtAlpcSendWaitReceivePort(server, 0, NULL, NULL, &msg, &n, NULL, &zero) == STATUS(c0000037));
    CHECK(CloseHandle(server) && CloseHandle(client) && CloseHandle(listener) && FreeLibrary(ntdll));
    puts("PASS pe_alpc_ports");
    return 0;
}
