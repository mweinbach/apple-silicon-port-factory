// Offline local client allocation and callback round-trip in Win64 declarations.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <stdlib.h>
#include <stddef.h>

#define RPC_BIND(name)                                                                  \
    __typeof__(&name) p_##name = (__typeof__(&name))(void *)GetProcAddress(rpc, #name); \
    CHECK(p_##name != NULL)

static __typeof__(&RpcSsGetThreadHandle) get_handle;
static RPC_SS_THREAD_HANDLE observed;
static unsigned allocations, releases;
static size_t last_size;

static void *__RPC_API client_allocate(size_t size) {
    observed = get_handle();
    ++allocations;
    last_size = size;
    return malloc(size);
}

static void __RPC_API client_free(void *memory) {
    observed = get_handle();
    ++releases;
    free(memory);
}

int main(void) {
    _Static_assert(sizeof(void *) == 8 && sizeof(RPC_STATUS) == 4, "Win64");
    _Static_assert(offsetof(MIDL_STUB_MESSAGE, pfnAllocate) == 120, "stub allocator");
    _Static_assert(offsetof(MIDL_STUB_MESSAGE, pfnFree) == 128, "stub release");
    HMODULE rpc = LoadLibraryA("rpcrt4.dll");
    CHECK(rpc);
    RPC_BIND(RpcSmEnableAllocate);
    RPC_BIND(RpcSmDisableAllocate);
    RPC_BIND(RpcSmAllocate);
    RPC_BIND(RpcSmFree);
    RPC_BIND(RpcSmClientFree);
    RPC_BIND(RpcSmGetThreadHandle);
    RPC_BIND(RpcSmSetThreadHandle);
    RPC_BIND(RpcSmSetClientAllocFree);
    RPC_BIND(RpcSmSwapClientAllocFree);
    RPC_BIND(RpcSsEnableAllocate);
    RPC_BIND(RpcSsDisableAllocate);
    RPC_BIND(RpcSsAllocate);
    RPC_BIND(RpcSsFree);
    RPC_BIND(RpcSsGetThreadHandle);
    RPC_BIND(RpcSsSetThreadHandle);
    RPC_BIND(RpcSsSetClientAllocFree);
    RPC_BIND(RpcSsSwapClientAllocFree);
    RPC_BIND(NdrRpcSmClientAllocate);
    RPC_BIND(NdrRpcSmClientFree);
    RPC_BIND(NdrRpcSmSetClientToOsf);
    RPC_BIND(NdrAllocate);
    RPC_BIND(NdrPointerFree);
    RPC_BIND(NdrOleAllocate);
    RPC_BIND(NdrOleFree);

    get_handle = p_RpcSsGetThreadHandle;
    RPC_STATUS status = -1;
    CHECK(p_RpcSmGetThreadHandle(&status) == NULL && status == RPC_S_OK);
    MIDL_STUB_MESSAGE stub = {0};
    stub.pfnAllocate = client_allocate;
    stub.pfnFree = client_free;
    p_NdrRpcSmSetClientToOsf(&stub);
    CHECK(stub.pfnAllocate == client_allocate && stub.pfnFree == client_free);
    CHECK(p_RpcSmEnableAllocate() == RPC_S_OK);
    RPC_SS_THREAD_HANDLE owner = get_handle();
    CHECK(owner && p_RpcSmGetThreadHandle(&status) == owner && status == RPC_S_OK);

    unsigned char bytes[sizeof(RPC_STATUS) + 2];
    memset(bytes, 0x5b, sizeof(bytes));
    unsigned char *block = p_RpcSmAllocate(17, (RPC_STATUS *)(bytes + 1));
    memcpy(&status, bytes + 1, sizeof(status));
    CHECK(block && !((uintptr_t)block & 15) && status == RPC_S_OK);
    CHECK(bytes[0] == 0x5b && bytes[sizeof(bytes) - 1] == 0x5b);
    memset(block, 0x1f, 17);
    CHECK(p_RpcSmAllocate(SIZE_MAX, &status) == NULL && status == RPC_S_OUT_OF_MEMORY);
    CHECK(p_RpcSmAllocate(4, NULL) == NULL);
    CHECK(p_RpcSmSetThreadHandle(NULL) == RPC_S_OK && !get_handle());
    p_RpcSsSetThreadHandle(owner);
    CHECK(get_handle() == owner);

    p_RpcSsEnableAllocate();
    RPC_SS_THREAD_HANDLE nested = get_handle();
    CHECK(nested && nested != owner);
    CHECK(p_RpcSmFree(block) == RPC_S_INVALID_ARG);
    void *inner = p_RpcSsAllocate(32);
    CHECK(inner);
    p_RpcSsFree(inner);
    p_RpcSsDisableAllocate();
    CHECK(get_handle() == owner && block[16] == 0x1f);
    CHECK(p_RpcSmSetThreadHandle(nested) == RPC_S_INVALID_ARG);
    CHECK(p_RpcSmFree(block) == RPC_S_OK);
    CHECK(p_RpcSmFree(block) == RPC_S_INVALID_ARG);
    CHECK(p_RpcSsAllocate(17) != block);

    RPC_CLIENT_ALLOC *old_alloc = NULL;
    RPC_CLIENT_FREE *old_free = NULL;
    CHECK(!p_RpcSmSwapClientAllocFree(client_allocate, client_free, &old_alloc, &old_free));
    CHECK(old_alloc == p_RpcSsAllocate && old_free == p_RpcSsFree);
    void *direct = old_alloc(19);
    CHECK(direct);
    old_free(direct);
    CHECK(!allocations && !releases);

    void *first = p_NdrRpcSmClientAllocate(11);
    CHECK(first && allocations == 1 && last_size == 11 && observed == owner);
    observed = NULL;
    CHECK(p_RpcSmClientFree(first) == RPC_S_OK && releases == 1 && observed == owner);
    p_NdrRpcSmSetClientToOsf(&stub);
    CHECK(stub.pfnAllocate == p_NdrRpcSmClientAllocate && stub.pfnFree == p_NdrRpcSmClientFree);
    void *second = stub.pfnAllocate(21);
    CHECK(second && last_size == 21 && allocations == 2);
    stub.pfnFree(second);
    CHECK(releases == 2);
    void *node = p_NdrAllocate(&stub, 13);
    CHECK(node && allocations == 3 && last_size == 40);
    CHECK((unsigned char *)stub.pMemoryList == (unsigned char *)node + 16);
    unsigned char format[] = {0x12, 8, 0x08, 0x5c};
    p_NdrPointerFree(&stub, node, format);
    CHECK(releases == 3 && observed == owner);

    RPC_CLIENT_ALLOC *guest_alloc = NULL;
    RPC_CLIENT_FREE *guest_free = NULL;
    p_RpcSsSwapClientAllocFree(old_alloc, old_free, &guest_alloc, &guest_free);
    CHECK(guest_alloc == client_allocate && guest_free == client_free);
    void *managed = p_NdrRpcSmClientAllocate(17);
    CHECK(managed && allocations == 3);
    p_NdrRpcSmClientFree(managed);
    CHECK(releases == 3 && p_RpcSmFree(managed) == RPC_S_INVALID_ARG);
    CHECK(p_RpcSmSetClientAllocFree(guest_alloc, guest_free) == RPC_S_OK);
    void *third = p_NdrRpcSmClientAllocate(7);
    CHECK(third && allocations == 4 && last_size == 7);
    p_NdrRpcSmClientFree(third);
    CHECK(releases == 4);
    p_RpcSsSetClientAllocFree(old_alloc, old_free);

    // Real GetProcAddress values identify synthetic builtin thunks in this runtime.
    HMODULE ucrt = LoadLibraryA("ucrtbase.dll");
    CHECK(ucrt);
    RPC_CLIENT_ALLOC *crt_alloc = (RPC_CLIENT_ALLOC *)(void *)GetProcAddress(ucrt, "malloc");
    RPC_CLIENT_FREE *crt_free = (RPC_CLIENT_FREE *)(void *)GetProcAddress(ucrt, "free");
    CHECK(crt_alloc && crt_free);
    CHECK(p_RpcSmSetClientAllocFree(p_NdrRpcSmClientAllocate, p_NdrRpcSmClientFree) == RPC_S_INVALID_ARG);
    CHECK(p_RpcSmSetClientAllocFree(p_NdrOleAllocate, p_RpcSsFree) == RPC_S_INVALID_ARG);
    CHECK(p_RpcSmSetClientAllocFree((RPC_CLIENT_ALLOC *)(void *)p_NdrAllocate, p_NdrOleFree) ==
          RPC_S_INVALID_ARG);
    CHECK(p_RpcSmSetClientAllocFree((RPC_CLIENT_ALLOC *)(void *)p_NdrOleFree, p_NdrOleFree) ==
          RPC_S_INVALID_ARG);
    CHECK(!p_RpcSmSetClientAllocFree(p_NdrOleAllocate, p_NdrOleFree));
    void *ole = p_NdrRpcSmClientAllocate(21);
    CHECK(ole);
    p_NdrRpcSmClientFree(ole);
    CHECK(!p_RpcSmSwapClientAllocFree(p_RpcSsAllocate, p_RpcSsFree, &guest_alloc, &guest_free));
    CHECK(guest_alloc == p_NdrOleAllocate && guest_free == p_NdrOleFree);
    MIDL_STUB_MESSAGE explicit_hooks = {0};
    explicit_hooks.pfnAllocate = p_NdrRpcSmClientAllocate;
    explicit_hooks.pfnFree = p_NdrRpcSmClientFree;
    node = p_NdrAllocate(&explicit_hooks, 13);
    CHECK(node);
    p_NdrPointerFree(&explicit_hooks, node, format);
    CHECK(p_RpcSmFree(node) == RPC_S_INVALID_ARG);
    CHECK(!p_RpcSmSwapClientAllocFree(crt_alloc, crt_free, &guest_alloc, &guest_free));
    CHECK(guest_alloc == p_RpcSsAllocate && guest_free == p_RpcSsFree);
    void *crt = p_NdrRpcSmClientAllocate(15);
    CHECK(crt && p_RpcSmClientFree(crt) == RPC_S_OK);
    CHECK(!p_RpcSmSwapClientAllocFree(old_alloc, old_free, &guest_alloc, &guest_free));
    CHECK(guest_alloc == crt_alloc && guest_free == crt_free);
    CHECK(FreeLibrary(ucrt));
    CHECK(!p_RpcSmDisableAllocate() && !get_handle());
    CHECK(p_RpcSmSetThreadHandle(owner) == RPC_S_INVALID_ARG);

    // Outside a managed scope, the previous callbacks use the client CRT.
    CHECK(!p_RpcSmSwapClientAllocFree(client_allocate, client_free, &old_alloc, &old_free));
    CHECK(old_alloc && old_free);
    direct = old_alloc(16);
    CHECK(direct);
    old_free(direct);
    CHECK(!p_RpcSmSetClientAllocFree(old_alloc, old_free));
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_stub_memory");
    return 0;
}
