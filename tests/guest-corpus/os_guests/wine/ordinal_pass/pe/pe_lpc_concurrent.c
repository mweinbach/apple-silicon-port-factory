// Multiplex independent guest threads on a waitable local port. All
// connections are admitted before any request is sent.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define NT(fn, ...) static LONG (WINAPI *p##fn)(__VA_ARGS__)
#define GET(fn) do { p##fn = (void *)GetProcAddress(ntdll, #fn); CHECK(p##fn); } while (0)
#define STATUS(n) ((LONG)0x##n)
enum { CLIENTS = 4, PAGE = 4096, SPAN = PAGE + 7 };
typedef struct { USHORT len, max; WCHAR *text; } Name;
typedef struct { ULONG len; HANDLE root; Name *name; ULONG flags; void *sd, *qos; } Attr;
typedef struct { ULONG flags; SECURITY_QUALITY_OF_SERVICE qos; SIZE_T max, rest[6]; } Config;
typedef struct { BYTE *base; ULONG size; } Extent;
typedef struct {
    USHORT len, total, kind, info;
    ULONG_PTR pid, tid;
    ULONG id;
    ULONG_PTR view;
    ULONG slot, ack;
    ULONG count;
    Extent extents[2];
} Msg;
_Static_assert(sizeof(Msg) == 88 && offsetof(Msg, slot) == 40 && offsetof(Msg, extents) == 56, "frame");
_Static_assert(sizeof(Config) == 72, "port configuration");

NT(NtAlpcCreatePort, HANDLE *, Attr *, Config *);
NT(NtSecureConnectPort, HANDLE *, Name *, void *, void *, void *, void *, ULONG *, void *, ULONG *);
NT(NtListenPort, HANDLE, Msg *);
NT(NtAcceptConnectPort, HANDLE *, ULONG_PTR, Msg *, BOOLEAN, void *, void *);
NT(NtCompleteConnectPort, HANDLE);
NT(NtRequestWaitReplyPort, HANDLE, Msg *, Msg *);
NT(NtReplyWaitReceivePort, HANDLE, ULONG_PTR *, Msg *, Msg *);
NT(NtReplyPort, HANDLE, Msg *);
NT(NtReadRequestData, HANDLE, Msg *, ULONG, void *, SIZE_T, SIZE_T *);
NT(NtWriteRequestData, HANDLE, Msg *, ULONG, const void *, SIZE_T, SIZE_T *);

static WCHAR path[] = L"\\BaseNamedObjects\\PeConcurrentLpc";
static Name name = {sizeof(path) - 2, sizeof(path), path};
static HANDLE go;

static DWORD WINAPI call_server(void *arg) {
    ULONG slot = (ULONG)(ULONG_PTR)arg, hello = slot, n = 4;
    SECURITY_QUALITY_OF_SERVICE qos = {sizeof(qos), SecurityImpersonation, 0, 0};
    HANDLE client = NULL;
    CHECK(pNtSecureConnectPort(&client, &name, &qos, NULL, NULL, NULL, NULL, &hello, &n) == 0);
    CHECK(client && n == 4 && hello == slot + 100);
    CHECK(WaitForSingleObject(go, 10000) == WAIT_OBJECT_0);
    BYTE *page = VirtualAlloc(NULL, 2 * PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    BYTE *heap = HeapAlloc(GetProcessHeap(), 0, 8);
    CHECK(page && heap);
    memset(page, (int)(10 + slot), 2 * PAGE);
    memset(heap, (int)(20 + slot), 8);
    DWORD previous;
    CHECK(VirtualProtect(page + PAGE, PAGE, PAGE_READONLY, &previous));
    Msg request = {.len = 48, .total = sizeof(Msg), .info = 48, .slot = slot, .count = 2,
                   .extents = {{page + 1, SPAN}, {heap, 8}}}, response;
    CHECK(pNtRequestWaitReplyPort(client, &request, &response) == 0);
    CHECK(response.kind == 2 && response.slot == slot && response.ack == slot + 200);
    CHECK(page[0] == 10 + slot && page[1] == 10 + slot && page[SPAN] == 10 + slot);
    CHECK(heap[0] == 30 + slot && heap[7] == 30 + slot);
    CHECK(HeapFree(GetProcessHeap(), 0, heap) && VirtualFree(page, 0, MEM_RELEASE));
    CHECK(CloseHandle(client));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ntdll = LoadLibraryA("ntdll.dll");
    CHECK(ntdll);
    GET(NtAlpcCreatePort); GET(NtSecureConnectPort); GET(NtListenPort);
    GET(NtAcceptConnectPort); GET(NtCompleteConnectPort); GET(NtRequestWaitReplyPort);
    GET(NtReplyWaitReceivePort); GET(NtReplyPort); GET(NtReadRequestData); GET(NtWriteRequestData);

    Attr oa = {.len = sizeof(oa), .name = &name, .flags = 0x40};
    Config config = {.flags = 0x60000, .max = sizeof(Msg)}; // ALLOW_LPC and WAITABLE
    HANDLE listener = NULL, threads[CLIENTS], accepted[CLIENTS] = {0};
    DWORD tids[CLIENTS];
    go = CreateEventA(NULL, TRUE, FALSE, NULL);
    CHECK(go && pNtAlpcCreatePort(&listener, &oa, &config) == 0 && listener);
    for (ULONG i = 0; i < CLIENTS; ++i) {
        threads[i] = CreateThread(NULL, 0, call_server, (void *)(ULONG_PTR)i, 0, &tids[i]);
        CHECK(threads[i]);
    }
    for (ULONG i = 0; i < CLIENTS; ++i) {
        Msg hello;
        CHECK(WaitForSingleObject(listener, 10000) == WAIT_OBJECT_0);
        CHECK(pNtListenPort(listener, &hello) == 0 && hello.kind == 10 && hello.len == 4);
        ULONG slot = hello.slot;
        CHECK(slot < CLIENTS && hello.tid == tids[slot] && !accepted[slot]);
        hello.slot += 100;
        CHECK(pNtAcceptConnectPort(&accepted[slot], slot + 1, &hello, TRUE, NULL, NULL) == 0);
        CHECK(pNtCompleteConnectPort(accepted[slot]) == 0);
    }
    CHECK(SetEvent(go));
    Msg requests[CLIENTS] = {0};
    for (ULONG i = 0; i < CLIENTS; ++i) {
        Msg msg;
        ULONG_PTR ctx = 0;
        CHECK(WaitForSingleObject(listener, 10000) == WAIT_OBJECT_0);
        CHECK(pNtReplyWaitReceivePort(listener, &ctx, NULL, &msg) == 0 && msg.kind == 1);
        ULONG slot = msg.slot;
        CHECK(slot < CLIENTS && ctx == slot + 1 && msg.tid == tids[slot] && !requests[slot].id);
        requests[slot] = msg;
    }
    for (ULONG i = 0; i < CLIENTS; ++i) {
        Msg reply = requests[i];
        HANDLE own = accepted[i], wrong = accepted[(i + 1) % CLIENTS];
        BYTE buf[SPAN];
        SIZE_T n = 13;
        CHECK(pNtReadRequestData(wrong, &reply, 0, buf, SPAN, &n) == STATUS(c000021f) && n == 13);
        CHECK(pNtReadRequestData(own, &reply, 0, buf, SPAN, &n) == 0 && n == SPAN);
        CHECK(buf[0] == 10 + i && buf[SPAN - 1] == 10 + i);
        memset(buf, 0x77, SPAN);
        CHECK(pNtWriteRequestData(own, &reply, 0, buf, SPAN, &n) == STATUS(c0000005));
        CHECK(pNtReadRequestData(own, &reply, 1, buf, 8, &n) == 0 && n == 8 && buf[0] == 20 + i);
        memset(buf, (int)(30 + i), 8);
        CHECK(pNtWriteRequestData(own, &reply, 1, buf, 8, &n) == 0 && n == 8);
        reply.len = 8; reply.total = 48; reply.info = 0; reply.ack = i + 200;
        CHECK(pNtReplyPort(wrong, &reply) == STATUS(c000021f));
        CHECK(pNtReplyPort(own, &reply) == 0);
    }
    for (ULONG i = 0; i < CLIENTS; ++i) {
        DWORD result;
        CHECK(WaitForSingleObject(threads[i], 10000) == WAIT_OBJECT_0);
        CHECK(GetExitCodeThread(threads[i], &result) && result == 0);
        CHECK(CloseHandle(threads[i]) && CloseHandle(accepted[i]));
    }
    CHECK(CloseHandle(go) && CloseHandle(listener) && FreeLibrary(ntdll));
    puts("PASS pe_lpc_concurrent");
    return 0;
}
