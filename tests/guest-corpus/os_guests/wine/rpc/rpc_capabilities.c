// Validate local rpcrt4 capability queries, ownership, and a reentrant UUID
// inquiry function. No endpoint, listener or external RPC invocation.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>

typedef void(WINAPI *object_lookup_fn)(const BYTE *, BYTE *, LONG *);
static LONG(WINAPI *set_lookup)(object_lookup_fn);
static LONG(WINAPI *set_type)(const BYTE *, const BYTE *);
static LONG(WINAPI *get_type)(const BYTE *, BYTE *);
static DWORD lookup_calls;

static void WINAPI rpc_object_callback(const BYTE *input, BYTE *output, LONG *status) {
    static const BYTE permanent[16] = {0x98, 0x76, 0x54, 0x32};
    ++lookup_calls;
    *status = RPC_S_OBJECT_NOT_FOUND;
    if (!input || input[0] != 0x42 || !output || set_lookup(NULL) || set_type(input, permanent))
        return;
    memset(output, 0x22, 16);
    *status = RPC_S_OK;
}

static int rpc_capabilities(void) {
    HMODULE rpc = LoadLibraryA("rpcrt4.dll");
    CHECK(rpc);
#define RESOLVE(name) ((void *)GetProcAddress(rpc, #name))
    LONG(WINAPI * valid_a)(const char *) = RESOLVE(RpcNetworkIsProtseqValidA);
    LONG(WINAPI * valid_w)(const WCHAR *) = RESOLVE(RpcNetworkIsProtseqValidW);
    LONG(WINAPI * inq_a)(void **) = RESOLVE(RpcNetworkInqProtseqsA);
    LONG(WINAPI * inq_w)(void **) = RESOLVE(RpcNetworkInqProtseqsW);
    LONG(WINAPI * server_bindings)(void **) = RESOLVE(RpcServerInqBindings);
    LONG(WINAPI * release_a)(void **) = RESOLVE(RpcProtseqVectorFreeA);
    LONG(WINAPI * release_w)(void **) = RESOLVE(RpcProtseqVectorFreeW);
    LONG(WINAPI * client_pid)(void *, DWORD *) = RESOLVE(I_RpcBindingInqLocalClientPID);
    void *(WINAPI * current)(void) = RESOLVE(I_RpcGetCurrentCallHandle);
    void *(WINAPI * allocate)(DWORD) = RESOLVE(I_RpcAllocate);
    LONG(WINAPI * stats_free)(void **) = RESOLVE(RpcMgmtStatsVectorFree);
    LONG(WINAPI * interfaces_free)(void **) = RESOLVE(RpcIfIdVectorFree);
    set_lookup = RESOLVE(RpcObjectSetInqFn);
    set_type = RESOLVE(RpcObjectSetType);
    get_type = RESOLVE(RpcObjectInqType);
#undef RESOLVE
    CHECK(valid_a && valid_w && inq_a && inq_w && release_a && release_w);
    CHECK(client_pid && current && allocate && stats_free && set_lookup && set_type && get_type);

    CHECK(valid_a("ncalrpc") == RPC_S_PROTSEQ_NOT_SUPPORTED);
    CHECK(valid_w(L"ncacn_ip_tcp") == RPC_S_PROTSEQ_NOT_SUPPORTED);
    CHECK(valid_w(L"bogus") == RPC_S_INVALID_RPC_PROTSEQ);
    CHECK(valid_a("ncacn_foo") == RPC_S_INVALID_RPC_PROTSEQ);
    DWORD pid = 0x12345678;
    CHECK(current() == NULL);
    CHECK(client_pid(NULL, &pid) == RPC_S_NO_CALL_ACTIVE && pid == 0x12345678);
    void *vector = (void *)(uintptr_t)1;
    CHECK(inq_a(&vector) == RPC_S_NO_PROTSEQS && !vector);
    CHECK(release_a(&vector) == RPC_S_OK && !vector);
    vector = (void *)(uintptr_t)1;
    CHECK(inq_w(&vector) == RPC_S_NO_PROTSEQS && !vector);
    CHECK(release_w(&vector) == RPC_S_OK && !vector);
    vector = (void *)(uintptr_t)1;
    CHECK(server_bindings && server_bindings(&vector) == RPC_S_NO_BINDINGS && !vector);
    CHECK(server_bindings(NULL) == ERROR_INVALID_PARAMETER);
    BYTE *bytes = allocate(24);
    CHECK(bytes);
    char *text = allocate(8);
    CHECK(text);
    memcpy(text, "ncalrpc", 8);
    DWORD count = 2;
    memcpy(bytes, &count, 4);
    memcpy(bytes + 8, &text, 8);
    memcpy(bytes + 16, &text, 8);
    vector = bytes;
    CHECK(release_a(&vector) == ERROR_INVALID_PARAMETER && vector == bytes);
    CHECK(!strcmp(text, "ncalrpc"));
    count = 1;
    memcpy(bytes, &count, 4);
    CHECK(release_a(&vector) == RPC_S_OK && !vector);
    vector = allocate(8);
    CHECK(vector);
    memcpy(vector, &count, 4);
    CHECK(stats_free(&vector) == RPC_S_OK && !vector);

    CHECK(interfaces_free);
    bytes = allocate(16);
    void *id = allocate(20);
    CHECK(bytes && id);
    memcpy(bytes, &count, 4);
    memcpy(bytes + 8, &id, 8);
    vector = bytes;
    CHECK(interfaces_free(&vector) == RPC_S_OK && !vector);

    BYTE raw[34], nil[16] = {0};
    BYTE *input = raw + 1, *output = raw + 17;
    memset(raw, 0x42, sizeof(raw));
    CHECK(set_type(nil, input) == RPC_S_INVALID_OBJECT);
    CHECK(get_type(input, output) == RPC_S_OBJECT_NOT_FOUND && !memcmp(output, nil, 16));
    CHECK(set_lookup(rpc_object_callback) == RPC_S_OK);
    CHECK(get_type(input, output) == RPC_S_OK && lookup_calls == 1 && output[0] == 0x22);
    CHECK(set_type(input, output) == RPC_S_ALREADY_REGISTERED);
    CHECK(get_type(input, NULL) == RPC_S_OK);
    CHECK(get_type(input, output) == RPC_S_OK && lookup_calls == 1 && output[0] == 0x98);
    CHECK(set_type(input, NULL) == RPC_S_OK);
    CHECK(get_type(input, NULL) == RPC_S_OBJECT_NOT_FOUND);
    CHECK(raw[0] == 0x42 && raw[33] == 0x42);
    CHECK(FreeLibrary(rpc));
    return 0;
}

int main(void) {
    CHECK(rpc_capabilities() == 0);
    puts("PASS rpc_capabilities");
    return 0;
}
