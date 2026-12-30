// Win64 AlpcBasicInformation on listener, accepted, client and duplicate handles.
#include "check.h"
#include <stddef.h>

typedef LONG NT;
typedef struct {
    ULONG flags, sequence;
    ULONG_PTR context;
} Basic;
_Static_assert(sizeof(Basic) == 16 && offsetof(Basic, context) == 8, "ALPC_BASIC_INFORMATION");

typedef struct {
    USHORT length, maximum;
    WCHAR *text;
} Unicode;
typedef struct {
    ULONG length;
    HANDLE root;
    Unicode *name;
    ULONG flags;
    void *sd, *qos;
} Attributes;
typedef struct {
    ULONG flags, qos[3];
    SIZE_T limit, rest[6];
} Config;
typedef struct {
    USHORT data, length, type, offset;
    SIZE_T pid, tid;
    ULONG id, pad;
    SIZE_T callback;
    ULONG value;
} Message;
_Static_assert(offsetof(Message, value) == 40, "Win64 PORT_MESSAGE");

typedef NT(WINAPI *Query)(HANDLE, ULONG, void *, ULONG, ULONG *);
static Query query, zw_query;
static NT(WINAPI *receive)(HANDLE, ULONG, void *, void *, Message *, SIZE_T *, void *, INT64 *);
static NT(WINAPI *accept_port)(HANDLE *, HANDLE, ULONG, Attributes *, Config *, ULONG_PTR, Message *, void *,
                               BYTE);
static HANDLE listener, server;
static Basic listen_info, server_info;
static INT64 timeout = -50000000;
static const ULONG_PTR cookie = 0x1122334455667788ULL;

static DWORD WINAPI accept_once(void *unused) {
    (void)unused;
    Message m = {0};
    SIZE_T len = sizeof(m);
    CHECK(WaitForSingleObject(listener, 5000) == WAIT_OBJECT_0);
    // Query metadata while a connect is pending. It must remain queued.
    Basic live;
    CHECK(!zw_query(listener, 0, &live, sizeof(live), NULL));
    CHECK(!memcmp(&live, &listen_info, sizeof(live)));
    CHECK(WaitForSingleObject(listener, 0) == WAIT_OBJECT_0);
    CHECK(!receive(listener, 0, NULL, NULL, &m, &len, NULL, &timeout));
    CHECK(m.type == 10 && m.value == 41);
    Config attributes = {.flags = 0x20000, .limit = 1024};
    m.value++;
    CHECK(!accept_port(&server, listener, 0, NULL, &attributes, cookie, &m, NULL, TRUE));
    CHECK(!query(server, 0, &server_info, sizeof(server_info), NULL));
    CHECK(server_info.flags == attributes.flags && server_info.context == cookie);
    CHECK(server_info.sequence && server_info.sequence != listen_info.sequence);
    return 0;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    NT(WINAPI * create_port)(HANDLE *, Attributes *, Config *);
    NT(WINAPI * connect_port)(HANDLE *, Unicode *, Attributes *, Config *, ULONG, void *, Message *,
                              SIZE_T *, void *, void *, INT64 *);
    NT(WINAPI * disconnect_port)(HANDLE, ULONG);
#define LOAD(f, nm) CHECK((f = (void *)GetProcAddress(nt, nm)) != NULL)
    LOAD(query, "NtAlpcQueryInformation");
    LOAD(zw_query, "ZwAlpcQueryInformation");
    LOAD(create_port, "NtAlpcCreatePort");
    LOAD(connect_port, "NtAlpcConnectPort");
    LOAD(accept_port, "NtAlpcAcceptConnectPort");
    LOAD(receive, "NtAlpcSendWaitReceivePort");
    LOAD(disconnect_port, "NtAlpcDisconnectPort");
#undef LOAD
    WCHAR label[] = L"\\RPC Control\\BasicPortInfoCorpus";
    Unicode name = {sizeof(label) - 2, sizeof(label), label};
    Attributes a = {sizeof(a), NULL, &name, 0x40, NULL, NULL};
    Config cfg = {.flags = 0x40000, .limit = 1024};
    CHECK(!create_port(&listener, &a, &cfg));

    ULONG needed = 0;
    CHECK(query(listener, 0, NULL, 0, &needed) == (NT)0xc0000004 && needed == sizeof(Basic));
    BYTE buf[24], untouched[24];
    memset(buf, 0xa5, sizeof(buf));
    memcpy(untouched, buf, sizeof(buf));
    CHECK(zw_query(listener, 0, buf, 15, NULL) == (NT)0xc0000004);
    CHECK(query(listener, 1, buf, 16, NULL) == (NT)0xc00000bb);
    CHECK(query(NULL, 0, buf, 16, NULL) == (NT)0xc0000008);
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(event && query(event, 0, buf, 16, NULL) == (NT)0xc0000024);
    CHECK(CloseHandle(event));
    CHECK(query(listener, 0, NULL, 16, NULL) == (NT)0xc0000005);
    CHECK(query(listener, 0, buf, 16, (ULONG *)1) == (NT)0xc0000005);
    CHECK(!memcmp(buf, untouched, sizeof(buf)));
    SYSTEM_INFO sys;
    GetSystemInfo(&sys);
    BYTE *span = VirtualAlloc(NULL, 2 * sys.dwPageSize, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(span);
    BYTE *split = span + sys.dwPageSize - 8;
    memcpy(split, untouched, 8);
    DWORD old;
    CHECK(VirtualProtect(split + 8, sys.dwPageSize, PAGE_READONLY, &old));
    needed = 0x77777777;
    CHECK(zw_query(listener, 0, split, 16, &needed) == (NT)0xc0000005);
    CHECK(!memcmp(split, untouched, 8) && needed == 0x77777777);
    CHECK(VirtualFree(span, 0, MEM_RELEASE));

    // Exercise a larger buffer, unaligned storage and a 4-byte stack argument.
    ULONG lengths[2] = {0, 0xabcdef01};
    CHECK(!zw_query(listener, 0, buf + 1, 23, lengths));
    CHECK(lengths[0] == sizeof(Basic) && lengths[1] == 0xabcdef01);
    CHECK(buf[0] == 0xa5 && !memcmp(buf + 17, untouched + 17, 7));
    memcpy(&listen_info, buf + 1, sizeof(Basic));
    CHECK(listen_info.flags == cfg.flags && listen_info.sequence && !listen_info.context);

    HANDLE worker = CreateThread(NULL, 0, accept_once, NULL, 0, NULL);
    CHECK(worker);
    Message m = {.data = 4, .length = 44, .value = 41};
    SIZE_T len = sizeof(m);
    HANDLE client = NULL;
    Config client_cfg = {.flags = 0x70000, .limit = 1024};
    CHECK(!connect_port(&client, &name, NULL, &client_cfg, 0, NULL, &m, &len, NULL, NULL, &timeout));
    CHECK(client && m.value == 42);
    CHECK(WaitForSingleObject(worker, 5000) == WAIT_OBJECT_0);
    DWORD code;
    CHECK(GetExitCodeThread(worker, &code) && !code && CloseHandle(worker));
    Basic result;
    CHECK(!query(client, 0, &result, sizeof(result), NULL));
    CHECK(result.flags == client_cfg.flags && result.context == 0);
    CHECK(result.sequence && result.sequence != server_info.sequence);
    CHECK(result.sequence != listen_info.sequence);
    HANDLE copy;
    HANDLE self = GetCurrentProcess();
    CHECK(DuplicateHandle(self, server, self, &copy, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(!zw_query(copy, 0, &result, sizeof(result), NULL));
    CHECK(!memcmp(&result, &server_info, sizeof(result)));
    CHECK(CloseHandle(server));
    CHECK(query(server, 0, &result, sizeof(result), NULL) == (NT)0xc0000008);
    CHECK(!disconnect_port(client, 0));
    CHECK(!query(copy, 0, &result, sizeof(result), NULL));
    CHECK(!memcmp(&result, &server_info, sizeof(result)));
    CHECK(CloseHandle(copy) && CloseHandle(client) && CloseHandle(listener));
    puts("PASS alpc_query");
    return 0;
}
