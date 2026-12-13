// Local RPC manager metadata only. The caller invokes the selected vector
// directly. No endpoint, listener, remote call or authorization callback.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcdcep.h>
#include <rpcndr.h>
#include <stddef.h>

_Static_assert(sizeof(RPC_SERVER_INTERFACE) == 96, "Win64 server interface");
_Static_assert(offsetof(RPC_SERVER_INTERFACE, DispatchTable) == 48, "dispatch");
_Static_assert(offsetof(RPC_SERVER_INTERFACE, DefaultManagerEpv) == 72, "manager");
_Static_assert(offsetof(RPC_SERVER_INTERFACE, InterpreterInfo) == 80, "metadata");
_Static_assert(sizeof(RPC_DISPATCH_TABLE) == 24, "dispatch table");
_Static_assert(offsetof(MIDL_SERVER_INFO, DispatchTable) == 8, "default routines");

typedef LONG(WINAPI *manager)(LONG);
typedef RPC_STATUS(WINAPI *register3)(RPC_IF_HANDLE, UUID *, void *, UINT, UINT, UINT, RPC_IF_CALLBACK_FN *,
                                      void *);
static LONG WINAPI increment(LONG x) {
    return x + 1;
}
static LONG WINAPI twice(LONG x) {
    return x * 2;
}
static unsigned dispatch_count;
static void __RPC_STUB dispatch(PRPC_MESSAGE m) {
    (void)m;
    ++dispatch_count;
}

static int exercise(void) {
    HMODULE dll = LoadLibraryA("rpcrt4.dll");
    CHECK(dll);
#define BIND(name)                                                   \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p_##name)
    BIND(RpcServerRegisterIf);
    BIND(RpcServerRegisterIfEx);
    BIND(RpcServerInqIf);
    BIND(RpcServerUnregisterIfEx);
    BIND(RpcObjectSetType);
    BIND(RpcObjectInqType);
    BIND(RpcIfInqId);
#undef BIND
    register3 p_register3 = (void *)GetProcAddress(dll, "RpcServerRegisterIf3");
    CHECK(p_register3);
    UUID object = {0xaa7512cb, 0x1012, 0x4288, {0xbb, 0x8a, 0x27, 0x1c, 0x90, 0x31, 0x12, 0x02}};
    UUID type = {0x60f4d055, 0x852f, 0x4c99, {0x91, 0xc0, 0x55, 0x34, 0x28, 0xa4, 0xab, 0xc0}};
    UUID nil = {0}, found = {0};
    RPC_DISPATCH_FUNCTION dispatchers[] = {dispatch};
    RPC_DISPATCH_TABLE table = {1, dispatchers, 0};
    manager primary[] = {increment}, custom[] = {twice};
    RPC_SERVER_INTERFACE spec = {
        sizeof(spec),
        {{0xbbd31831, 0xa615, 0x4511, {0xbf, 2, 5, 0xaf, 0x20, 0x30, 0x40, 0x51}}, {1, 0}},
        {{0x8a885d04, 0x1ceb, 0x11c9, {0x9f, 0xe8, 8, 0, 0x2b, 0x10, 0x48, 0x60}}, {2, 0}},
        &table,
        0,
        NULL,
        primary,
        NULL,
        0};
    RPC_IF_ID id;
    CHECK(p_RpcIfInqId(&spec, &id) == RPC_S_OK && id.VersMajor == 1 && id.VersMinor == 0);
    void *epv = NULL;
    CHECK(p_RpcServerInqIf(&spec, NULL, &epv) == RPC_S_UNKNOWN_IF);
    CHECK(p_RpcServerRegisterIfEx(&spec, NULL, NULL, RPC_IF_AUTOLISTEN, 5, NULL) == RPC_S_CANNOT_SUPPORT);
    CHECK(p_register3(&spec, NULL, NULL, 0, 5, UINT_MAX, NULL, &id) == RPC_S_CANNOT_SUPPORT);
    CHECK(p_RpcServerRegisterIf(&spec, NULL, NULL) == RPC_S_OK);
    CHECK(p_RpcServerRegisterIf(&spec, &nil, NULL) == RPC_S_TYPE_ALREADY_REGISTERED);
    CHECK(p_RpcServerInqIf(&spec, &type, &epv) == RPC_S_UNKNOWN_MGR_TYPE);
    CHECK(p_RpcServerInqIf(&spec, &nil, &epv) == RPC_S_OK && epv == primary);
    CHECK(((manager *)epv)[0](17) == 18);

    CHECK(p_RpcObjectSetType(&object, &type) == RPC_S_OK);
    CHECK(p_RpcObjectInqType(&object, &found) == RPC_S_OK && !memcmp(&type, &found, sizeof(type)));
    CHECK(p_register3(&spec, &type, custom, 0, 5, UINT_MAX, NULL, NULL) == RPC_S_OK);
    CHECK(p_RpcServerInqIf(&spec, &found, &epv) == RPC_S_OK && epv == custom);
    CHECK(((manager *)epv)[0](17) == 34);
    CHECK(p_RpcServerUnregisterIfEx(&spec, &nil, 1) == RPC_S_OK);
    CHECK(p_RpcServerInqIf(&spec, NULL, &epv) == RPC_S_UNKNOWN_MGR_TYPE);

    RPC_SERVER_INTERFACE newer = spec;
    newer.InterfaceId.SyntaxVersion.MinorVersion = 1;
    CHECK(p_RpcServerRegisterIfEx(&newer, &type, primary, 0, 7, NULL) == RPC_S_OK);
    CHECK(p_RpcServerInqIf(&newer, &found, &epv) == RPC_S_OK && epv == primary);
    CHECK(p_RpcServerUnregisterIfEx(NULL, &type, 0) == RPC_S_OK);
    CHECK(p_RpcServerInqIf(&spec, &type, &epv) == RPC_S_UNKNOWN_IF);
    CHECK(p_RpcServerInqIf(&newer, &type, &epv) == RPC_S_UNKNOWN_IF);
    CHECK(p_RpcObjectSetType(&object, NULL) == RPC_S_OK);

    MIDL_SERVER_INFO info;
    memset(&info, 0, sizeof(info));
    info.DispatchTable = (const SERVER_ROUTINE *)primary;
    spec.InterpreterInfo = &info;
    spec.DefaultManagerEpv = NULL;
    CHECK(p_RpcServerRegisterIf(&spec, NULL, NULL) == RPC_S_OK);
    CHECK(p_RpcServerInqIf(&spec, NULL, &epv) == RPC_S_OK && epv == primary);
    CHECK(p_RpcServerUnregisterIfEx(&spec, NULL, 0) == RPC_S_OK);
    CHECK(p_RpcServerInqIf(&spec, NULL, &epv) == RPC_S_UNKNOWN_IF);
    CHECK(dispatch_count == 0 && primary[0](17) == 18 && custom[0](17) == 34);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(exercise() == 0);
    puts("PASS rpc_managers");
    return 0;
}
