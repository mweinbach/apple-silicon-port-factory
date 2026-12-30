// One process, two Windows threads. Check waitable ALPC connection ports,
// accepted and refused handshakes, request/reply routing and message context.
#include "check.h"
#include <stddef.h>
typedef LONG NT;
typedef struct {
    USHORT length, maximum;
    WCHAR *text;
} Unicode;
typedef struct {
    DWORD size;
    HANDLE root;
    Unicode *name;
    DWORD flags;
    void *sd, *qos;
} Attributes;
typedef struct {
    DWORD flags, qos[3];
    SIZE_T limit, rest[6];
} Config;
typedef struct {
    USHORT data, size, type, offset;
    SIZE_T pid, tid;
    DWORD id, pad;
    SIZE_T callback;
    DWORD value;
} Message;
_Static_assert(offsetof(Message, value) == 40, "PORT_MESSAGE size");

static NT(WINAPI *create_port)(HANDLE *, Attributes *, Config *);
static NT(WINAPI *connect_port)(HANDLE *, Unicode *, Attributes *, Config *, DWORD, void *, Message *,
                                SIZE_T *, void *, void *, INT64 *);
static NT(WINAPI *accept_port)(HANDLE *, HANDLE, DWORD, Attributes *, Config *, SIZE_T, Message *, void *,
                               BYTE);
static NT(WINAPI *identify)(HANDLE, Message *, DWORD);
static NT(WINAPI *exchange)(HANDLE, DWORD, Message *, void *, Message *, SIZE_T *, void *, INT64 *);
static NT(WINAPI *reply_port)(HANDLE, const Message *);
static NT(WINAPI *disconnect_port)(HANDLE, DWORD);
static NT(WINAPI *init_attrs)(DWORD, void *, SIZE_T, SIZE_T *);
static void *(WINAPI *get_attr)(void *, DWORD);
static WCHAR label[] = L"\\RPC Control\\LocalPortCorpus";
static Unicode name = {sizeof(label) - 2, sizeof(label), label};
static Config cfg = {.flags = 0x40000, .limit = 1024};
static INT64 timeout = -50000000;
static HANDLE listener;
enum {
    SECURITY_ATTR = 0x80000000u,
    CONTEXT_ATTR = 0x20000000,
    WORK_ATTR = 0x02000000,
    RX_ATTRS = 0xe2000000u
};
typedef struct {
    DWORD allocated, valid, flags, pad;
    void *qos;
    INT_PTR handle;
} Security;
typedef struct {
    SIZE_T port, message;
    DWORD sequence, id, callback, pad;
} Context;
_Static_assert(sizeof(Security) == 32 && sizeof(Context) == 32, "ALPC attribute sizes");

static int check_identity(Message *request) {
    HANDLE view = NULL;
    Message changed = *request;
    changed.size = 4;
    CHECK(identify(listener, &changed, 0) == (NT)0xc000000d);
    changed = *request;
    changed.tid++;
    CHECK(identify(listener, &changed, 0) == (NT)0xc000000d);
    CHECK(identify(listener, request, 8) == (NT)0xc00000bb);
    CHECK(!OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &view) && GetLastError() == ERROR_NO_TOKEN);
    CHECK(!identify(listener, request, 0));
    CHECK(!OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, FALSE, &view) &&
          GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!OpenThreadToken(GetCurrentThread(), TOKEN_DUPLICATE, TRUE, &view) &&
          GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &view));
    DWORD level = 0, size = 0;
    CHECK(GetTokenInformation(view, TokenImpersonationLevel, &level, sizeof(level), &size));
    CHECK(size == sizeof(level) && level == SecurityIdentification);
    CHECK(RevertToSelf() && CloseHandle(view));
    CHECK(!OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &view) && GetLastError() == ERROR_NO_TOKEN);
    return 0;
}

static DWORD WINAPI serve(void *unused) {
    (void)unused;
    _Alignas(8) BYTE attrs[104];
    SIZE_T needed = 0;
    CHECK(init_attrs(0x20000000, NULL, 0, &needed) == (NT)0xc0000023 && needed == 40);
    CHECK(!init_attrs(0x20000000, attrs, sizeof(attrs), &needed));
    CHECK(init_attrs(RX_ATTRS, NULL, 0, &needed) == (NT)0xc0000023 && needed == sizeof(attrs));
    CHECK(!init_attrs(RX_ATTRS, attrs, sizeof(attrs), &needed));
    CHECK(get_attr(attrs, CONTEXT_ATTR) == attrs + 64 && get_attr(attrs, WORK_ATTR) == attrs + 96);
    HANDLE peer = NULL;
    Message m;
    for (int allow = 0; allow <= 1; ++allow) {
        CHECK(WaitForSingleObject(listener, 5000) == WAIT_OBJECT_0);
        SIZE_T n = sizeof(m);
        CHECK(!exchange(listener, 0, NULL, NULL, &m, &n, NULL, &timeout));
        CHECK(m.type == 10 && m.value == 41 && m.pid == GetCurrentProcessId() &&
              m.tid != GetCurrentThreadId());
        if (allow) {
            CHECK(!check_identity(&m));
        } else {
            CHECK(identify(listener, &m, 0) == (NT)0xc00000bb);
        }
        m.value = 42;
        CHECK(!accept_port(&peer, listener, 0, NULL, &cfg, 0x1122334455667788ULL, &m, NULL, (BYTE)allow));
        CHECK((peer != NULL) == allow);
        CHECK(identify(listener, &m, 0) == (NT)0xc000000d);
    }
    CHECK(WaitForSingleObject(listener, 5000) == WAIT_OBJECT_0);
    SIZE_T n = 8;
    CHECK(exchange(listener, 0, NULL, NULL, &m, &n, attrs, &timeout) == (NT)0xc0000023 && n == 44);
    CHECK(!exchange(listener, 0, NULL, NULL, &m, &n, attrs, &timeout));
    CHECK(m.type == 1 && m.value == 77 && m.id != 0);
    CHECK(((DWORD *)attrs)[1] == 0x20000000);
    BYTE *ctx = get_attr(attrs, 0x20000000);
    CHECK(ctx && *(SIZE_T *)ctx == 0x1122334455667788ULL && *(DWORD *)(ctx + 20) == m.id);
    m.value++;
    // A dispatcher can wake itself through the listener, then return a
    // request with ALPC_MSGFLG_RELEASE_MESSAGE via the same handle.
    Message wake = {.data = 4, .size = 44, .value = 23};
    CHECK(!exchange(listener, 0x10000, &wake, NULL, NULL, NULL, NULL, NULL));
    Message wrong = m;
    wrong.tid++;
    CHECK(reply_port(peer, &wrong) == (NT)0xc000021f);
    CHECK(!reply_port(peer, &m));
    CHECK(reply_port(peer, &m) == (NT)0xc000021f);
    CHECK(exchange(peer, 1, &m, NULL, NULL, NULL, NULL, NULL) == (NT)0xc000021f);
    n = sizeof(m);
    CHECK(!exchange(listener, 0, NULL, NULL, &m, &n, attrs, &timeout) && m.value == 23 && m.type == 3);
    n = sizeof(m);
    CHECK(!exchange(listener, 0, NULL, NULL, &m, &n, attrs, &timeout) && m.value == 88 && m.type == 1);
    CHECK(((DWORD *)attrs)[1] == (CONTEXT_ATTR | WORK_ATTR));
    CHECK(!*(UINT64 *)get_attr(attrs, WORK_ATTR));
    Context *ctx2 = get_attr(attrs, CONTEXT_ATTR);
    CHECK(ctx2->port == 0x1122334455667788ULL && !ctx2->message && ctx2->id == m.id);
    ctx2->id++;
    CHECK(exchange(listener, 0x10000, &m, attrs, NULL, NULL, NULL, NULL) == (NT)0xc000021f);
    ctx2->id--;
    m.value++;
    CHECK(!exchange(listener, 0x10000, &m, attrs, NULL, NULL, NULL, NULL));
    // Wait until the client has disconnected, then drain its final notice
    // through the per-client communication handle.
    CHECK(WaitForSingleObject(peer, 5000) == WAIT_OBJECT_0);
    n = sizeof(m);
    CHECK(!exchange(peer, 0, NULL, NULL, &m, &n, NULL, &timeout) && m.type == 5);
    CHECK(exchange(peer, 0, NULL, NULL, &m, &n, NULL, &timeout) == (NT)0xc0000037);
    CHECK(CloseHandle(peer));
    return 0;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
#define LOAD(f, n)                                                                                           \
    do {                                                                                                     \
        f = (void *)GetProcAddress(nt, n);                                                                   \
        CHECK(f);                                                                                            \
    } while (0)
    LOAD(create_port, "NtAlpcCreatePort");
    LOAD(connect_port, "NtAlpcConnectPort");
    LOAD(accept_port, "NtAlpcAcceptConnectPort");
    LOAD(identify, "NtAlpcImpersonateClientOfPort");
    LOAD(exchange, "NtAlpcSendWaitReceivePort");
    LOAD(reply_port, "NtReplyPort");
    LOAD(disconnect_port, "NtAlpcDisconnectPort");
    LOAD(init_attrs, "AlpcInitializeMessageAttribute");
    LOAD(get_attr, "AlpcGetMessageAttribute");
    Attributes a = {sizeof(a), NULL, &name, 0x40, NULL, NULL};
    CHECK(!create_port(&listener, &a, &cfg));
    HANDLE client = NULL;
    CHECK(create_port(&client, &a, &cfg) == (NT)0xc0000035 && !client);
    Message m = {.data = 4, .size = 44, .value = 41};
    SIZE_T n = sizeof(m);
    INT64 zero = 0;
    CHECK(connect_port(&client, &name, NULL, &cfg, 0, NULL, &m, &n, NULL, NULL, &zero) == 0x102);
    CHECK(!client && WaitForSingleObject(listener, 0) == WAIT_TIMEOUT);
    HANDLE worker = CreateThread(NULL, 0, serve, NULL, 0, NULL);
    CHECK(worker);
    CHECK(connect_port(&client, &name, NULL, &cfg, 0, NULL, &m, &n, NULL, NULL, &timeout) == (NT)0xc0000041);
    Config client_cfg = {.flags = 0x70000, .qos = {12, SecurityIdentification, 0x100}, .limit = 1024};
    Security sec = {.allocated = SECURITY_ATTR, .valid = SECURITY_ATTR, .handle = -2};
    Config wrong_qos = client_cfg;
    wrong_qos.qos[1] = SecurityImpersonation;
    CHECK(connect_port(&client, &name, NULL, &wrong_qos, 0, NULL, &m, &n, &sec, NULL, &zero) ==
          (NT)0xc00000bb);
    sec.flags = 1;
    CHECK(connect_port(&client, &name, NULL, &client_cfg, 0, NULL, &m, &n, &sec, NULL, &zero) ==
          (NT)0xc00000bb);
    sec.flags = 0;
    CHECK(!client &&
          !connect_port(&client, &name, NULL, &client_cfg, 0x20000, NULL, &m, &n, &sec, NULL, &timeout));
    CHECK(client && m.value == 42);
    m.value = 77;
    Message reply = {0};
    n = sizeof(reply);
    // A zero context is not the no-handle sentinel. Reject it before delivery.
    DWORD security[8] = {0x80000000, 0x80000000};
    CHECK(exchange(client, 0, &m, security, NULL, NULL, NULL, NULL) == (NT)0xc00000bb);
    CHECK(!exchange(client, 0x20000, &m, NULL, &reply, &n, NULL, &timeout));
    CHECK(reply.type == 2 && reply.value == 78);
    _Alignas(8) BYTE attrs[104], result[104];
    SIZE_T needed;
    CHECK(!init_attrs(RX_ATTRS, attrs, sizeof(attrs), &needed));
    CHECK(!init_attrs(RX_ATTRS, result, sizeof(result), &needed));
    ((DWORD *)attrs)[1] = CONTEXT_ATTR | WORK_ATTR;
    ((Context *)get_attr(attrs, CONTEXT_ATTR))->message = 0x123456789abcdef0ULL;
    m.value = 88;
    n = sizeof(reply);
    CHECK(!exchange(client, 0x20000, &m, attrs, &reply, &n, result, &timeout));
    CHECK(reply.type == 2 && reply.id == m.id && reply.value == 89);
    CHECK(((Context *)get_attr(result, CONTEXT_ATTR))->message == 0x123456789abcdef0ULL);
    CHECK(!disconnect_port(client, 0));
    CHECK(WaitForSingleObject(worker, 5000) == WAIT_OBJECT_0);
    DWORD code = 1;
    CHECK(GetExitCodeThread(worker, &code) && !code);
    CHECK(CloseHandle(worker) && CloseHandle(client) && CloseHandle(listener));
    CHECK(!create_port(&listener, &a, &cfg) && CloseHandle(listener));
    puts("PASS local_port");
    return 0;
}
