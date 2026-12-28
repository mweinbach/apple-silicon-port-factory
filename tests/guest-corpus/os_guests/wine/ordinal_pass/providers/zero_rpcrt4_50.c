// Dynamic Win64 guest test for verified guest-local rpcrt4.dll retail exports:
//   NdrTypeFlags (data table)
//   NdrGetTypeFlags
//   NdrUnmarshallBasetypeInline
//   NdrpMemoryIncrement
//   NdrOutInit
//   RpcUserFree
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef uint32_t (WINAPI *fn_NdrGetTypeFlags)(uint8_t);
typedef void (WINAPI *fn_NdrUnmarshallBasetypeInline)(void *, void *, uint8_t);
typedef uint8_t *(WINAPI *fn_NdrpMemoryIncrement)(void *, uint8_t *, const uint8_t *);
typedef void (WINAPI *fn_NdrOutInit)(void *, const uint8_t *, uint8_t **);
typedef void (WINAPI *fn_RpcUserFree)(void *, void *);
typedef void *(WINAPI *fn_NdrRpcSsDefaultAllocate)(size_t);
typedef void (WINAPI *fn_NdrRpcSsDefaultFree)(void *);

#define OFF_BUFFER          0x08u
#define OFF_BUFFER_START    0x10u
#define OFF_BUFFER_END      0x18u
#define OFF_ALLOC_ALL_NODES 0x40u
#define OFF_CORR_INC        0x60u
#define OFF_UFLAGS          0x61u
#define OFF_MAX_COUNT       0x68u
#define OFF_PFN_ALLOC       0x78u
#define OFF_PFN_FREE        0x80u
#define OFF_STACK_TOP       0x88u
#define OFF_ARRAY_INFO      0xe8u
#define OFF_MEMORY_LIST     0x138u

#define MEML_SIG            0x4d454d4cu
#define ASYNC_STATE_SIZE    0x70u
#define ASYNC_STATE_SIG     0x43595341u
#define ASYNC_MSG_SIZE      0x538u
#define ASYNC_MSG_SIG       0x63797341u
#define ASYNC_STUB_OFF      0x70u

static void wr_u32(uint8_t *base, size_t off, uint32_t v) {
    memcpy(base + off, &v, sizeof(v));
}

static uint32_t rd_u32(const uint8_t *base, size_t off) {
    uint32_t v = 0;
    memcpy(&v, base + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const uint8_t *base, size_t off) {
    uint64_t v = 0;
    memcpy(&v, base + off, sizeof(v));
    return v;
}

static void wr_ptr(uint8_t *base, size_t off, const void *p) {
    uintptr_t v = (uintptr_t)p;
    memcpy(base + off, &v, sizeof(v));
}

static uintptr_t rd_ptr(const uint8_t *base, size_t off) {
    uintptr_t v = 0;
    memcpy(&v, base + off, sizeof(v));
    return v;
}

static unsigned g_free_calls = 0;
static uintptr_t g_last_freed = 0;

static void WINAPI track_free(void *ptr) {
    g_free_calls++;
    g_last_freed = (uintptr_t)ptr;
}

static void free_meml_chain(uint8_t *stub, fn_NdrRpcSsDefaultFree pFree) {
    uintptr_t node = rd_ptr(stub, OFF_MEMORY_LIST);
    while (node != 0) {
        const uint8_t *n = (const uint8_t *)node;
        uint32_t sig = rd_u32(n, 0);
        uint32_t stored = rd_u32(n, 4);
        uintptr_t prev = rd_ptr(n, 16);
        if (sig == MEML_SIG && stored <= node) {
            pFree((void *)(node - stored));
        }
        node = prev;
    }
    wr_ptr(stub, OFF_MEMORY_LIST, NULL);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(k32 != NULL && rpc != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(rpc));

    const uint32_t *type_flags = (const uint32_t *)(const void *)GetProcAddress(rpc, "NdrTypeFlags");
    CHECK(type_flags != NULL);
    GET(rpc, fn_NdrGetTypeFlags, NdrGetTypeFlags);
    GET(rpc, fn_NdrUnmarshallBasetypeInline, NdrUnmarshallBasetypeInline);
    GET(rpc, fn_NdrpMemoryIncrement, NdrpMemoryIncrement);
    GET(rpc, fn_NdrOutInit, NdrOutInit);
    GET(rpc, fn_RpcUserFree, RpcUserFree);
    GET(rpc, fn_NdrRpcSsDefaultAllocate, NdrRpcSsDefaultAllocate);
    GET(rpc, fn_NdrRpcSsDefaultFree, NdrRpcSsDefaultFree);

    // Withheld combase-forwarded exceptions still resolve to distinct non-NULL thunks.
    FARPROC withheld_stub_init = GetProcAddress(rpc, "NdrStubInitializeMarshall");
    FARPROC withheld_var_vt = GetProcAddress(rpc, "NdrpVarVtOfTypeDesc");
    CHECK(withheld_stub_init != NULL && withheld_var_vt != NULL);
    CHECK((void *)withheld_stub_init != (void *)pNdrGetTypeFlags);
    CHECK((void *)withheld_var_vt != (void *)pNdrGetTypeFlags);
    CHECK((void *)withheld_stub_init != (void *)withheld_var_vt);

    // 1. NdrTypeFlags data export & NdrGetTypeFlags consistency across all 256 codes.
    CHECK(type_flags[0x00] == 0x0000u);
    CHECK(type_flags[0x01] == 0x0001u && type_flags[0x10] == 0x0001u);
    CHECK(type_flags[0x11] == 0x0202u && type_flags[0x14] == 0x0202u);
    CHECK(type_flags[0x15] == 0x0084u && type_flags[0x1a] == 0x0084u);
    CHECK(type_flags[0x1b] == 0x0008u && type_flags[0x21] == 0x0008u);
    CHECK(type_flags[0x22] == 0x0010u && type_flags[0x29] == 0x0010u);
    CHECK(type_flags[0x2a] == 0x00a0u && type_flags[0x2b] == 0x00a0u);
    CHECK(type_flags[0x2c] == 0x0000u);
    CHECK(type_flags[0x2d] == 0x00c0u && type_flags[0x2e] == 0x00c0u);
    CHECK(type_flags[0x2f] == 0x0002u);
    CHECK(type_flags[0x30] == 0x0100u && type_flags[0x32] == 0x0100u);
    CHECK(type_flags[0xb1] == 0x0084u && type_flags[0xb4] == 0x00c0u);
    CHECK(type_flags[0xb8] == 0x0001u && type_flags[0xb9] == 0x0001u);
    CHECK(type_flags[0xff] == 0x0000u);
    for (unsigned fc = 0; fc < 256; fc++) {
        CHECK(pNdrGetTypeFlags((uint8_t)fc) == type_flags[fc]);
    }

    // 2. NdrUnmarshallBasetypeInline: unaligned stub & arg, alignment, sign/zero extension.
    uint8_t stub_raw[402];
    memset(stub_raw, 0, sizeof(stub_raw));
    uint8_t *stub = stub_raw + 1;

    uint64_t wire_words[4];
    memset(wire_words, 0, sizeof(wire_words));
    uint8_t *wire = (uint8_t *)wire_words;
    wire[0] = 0xfeu;
    uint16_t v16 = 0x8001u;
    uint32_t v32_neg = 0x80000002u;
    uint64_t v64 = 0x1122334455667788ULL;
    uint32_t v32_u = 0x80000003u;
    memcpy(wire + 2, &v16, sizeof(v16));
    memcpy(wire + 4, &v32_neg, sizeof(v32_neg));
    memcpy(wire + 8, &v64, sizeof(v64));
    memcpy(wire + 16, &v32_u, sizeof(v32_u));

    wr_ptr(stub, OFF_BUFFER, wire);
    wr_ptr(stub, OFF_BUFFER_START, wire);
    wr_ptr(stub, OFF_BUFFER_END, wire + 20);

    uint8_t arg_raw[10];
    memset(arg_raw, 0xa5, sizeof(arg_raw));
    uint8_t *arg = arg_raw + 1;

    pNdrUnmarshallBasetypeInline(stub, arg, 0x01);
    CHECK(rd_u64(arg, 0) == 0x00000000000000feULL && rd_ptr(stub, OFF_BUFFER) == (uintptr_t)(wire + 1));

    pNdrUnmarshallBasetypeInline(stub, arg, 0x0d);
    CHECK(rd_u64(arg, 0) == 0x0000000000008001ULL && rd_ptr(stub, OFF_BUFFER) == (uintptr_t)(wire + 4));

    pNdrUnmarshallBasetypeInline(stub, arg, 0x08);
    CHECK(rd_u64(arg, 0) == 0xffffffff80000002ULL && rd_ptr(stub, OFF_BUFFER) == (uintptr_t)(wire + 8));

    pNdrUnmarshallBasetypeInline(stub, arg, 0x0b);
    CHECK(rd_u64(arg, 0) == 0x1122334455667788ULL && rd_ptr(stub, OFF_BUFFER) == (uintptr_t)(wire + 16));

    pNdrUnmarshallBasetypeInline(stub, arg, 0xb9);
    CHECK(rd_u64(arg, 0) == 0x0000000080000003ULL && rd_ptr(stub, OFF_BUFFER) == (uintptr_t)(wire + 20));
    CHECK(arg_raw[0] == 0xa5u && arg_raw[9] == 0xa5u);

    // FC_IGNORE validates Buffer <= BufferEnd without modifying arg.
    pNdrUnmarshallBasetypeInline(stub, NULL, 0x0f);
    CHECK(rd_u64(arg, 0) == 0x0000000080000003ULL);

    // 3. NdrpMemoryIncrement across pointers, structs, arrays, strings, unions, range.
    uint8_t *base_mem = (uint8_t *)(uintptr_t)0x20000u;
    const uint8_t f_rp[] = { 0x11, 0x08, 0x08, 0x5c };
    const uint8_t f_struct[] = { 0x15, 0x03, 0x18, 0x00 };
    const uint8_t f_lgfarr[] = { 0x1e, 0x03, 0x40, 0x01, 0x00, 0x00 };
    const uint8_t f_carray[] = { 0x1b, 0x01, 0x06, 0x00, 0x29, 0x00, 0x00, 0x00 };
    const uint8_t f_cstruct[] = {
        0x17, 0x03, 0x0c, 0x00, 0x02, 0x00,
        0x1b, 0x01, 0x06, 0x00, 0x29, 0x00, 0x00, 0x00
    };
    const uint8_t f_bogus_arr[] = {
        0x21, 0x03, 0x00, 0x00,
        0x29, 0x00, 0x00, 0x00,
        0xff, 0xff, 0xff, 0xff,
        0x4c, 0x00, 0x02, 0x00,
        0x15, 0x03, 0x0c, 0x00
    };
    const uint8_t f_cwstr[] = { 0x25, 0x44, 0x40, 0x00, 0x0a, 0x00 };
    const uint8_t f_eunion[] = { 0x2a, 0x48, 0x10, 0x00 };
    const uint8_t f_neunion[] = { 0x2b, 0x08, 0x29, 0x00, 0x00, 0x00, 0x02, 0x00, 0x18, 0x00 };
    const uint8_t f_um[] = { 0xb4, 0x00, 0x00, 0x00, 0x20, 0x00 };
    const uint8_t f_range[] = { 0xb7, 0x0d, 0, 0, 0, 0, 10, 0, 0, 0 };
    const uint8_t f_supp[] = { 0xb6, 0x00, 0x02, 0x00, 0x15, 0x03, 0x18, 0x00 };

    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_rp) == base_mem + 8);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_struct) == base_mem + 0x18);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_lgfarr) == base_mem + 0x140);

    uint32_t stack_count = 5u;
    wr_ptr(stub, OFF_STACK_TOP, &stack_count);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_carray) == base_mem + 30);
    CHECK(rd_ptr(stub, OFF_MAX_COUNT) == 5u);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_cstruct) == base_mem + 42);
    stub[OFF_UFLAGS] = 0x04u;
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_cstruct) == base_mem + 12);
    stub[OFF_UFLAGS] = 0x00u;

    uint32_t counts[2] = { 3u, 7u };
    uintptr_t arr_info[6] = { 0, (uintptr_t)counts, 0, (uintptr_t)counts, 0, 0 };
    wr_ptr(stub, OFF_ARRAY_INFO, arr_info);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_bogus_arr) == base_mem + 36);
    CHECK(arr_info[0] == 0);
    wr_ptr(stub, OFF_ARRAY_INFO, NULL);

    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_cwstr) == base_mem + 20);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_eunion) == base_mem + 20);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_neunion) == base_mem + 24);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_um) == base_mem + 32);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_range) == base_mem + 4);
    CHECK(pNdrpMemoryIncrement(stub, base_mem, f_supp) == base_mem + 0x18);

    // 4. NdrOutInit: simple ref, nested ref-to-ref, struct, MEML tracking, and bump arena.
    wr_ptr(stub, OFF_PFN_ALLOC, (const void *)(uintptr_t)pNdrRpcSsDefaultAllocate);
    wr_ptr(stub, OFF_PFN_FREE, (const void *)(uintptr_t)pNdrRpcSsDefaultFree);

    uint8_t out_raw[10];
    memset(out_raw, 0xcc, sizeof(out_raw));
    uint8_t **pp_unaligned = (uint8_t **)(void *)(out_raw + 1);
    pNdrOutInit(stub, f_rp, pp_unaligned);
    uintptr_t p_simple = rd_ptr(out_raw + 1, 0);
    CHECK(p_simple != 0 && rd_u32((const uint8_t *)p_simple, 0) == 0u);
    CHECK(out_raw[0] == 0xccu && out_raw[9] == 0xccu);
    uintptr_t meml = rd_ptr(stub, OFF_MEMORY_LIST);
    CHECK(meml != 0 && rd_u32((const uint8_t *)meml, 0) == MEML_SIG);
    CHECK(rd_ptr((const uint8_t *)meml, 8) == (uintptr_t)pp_unaligned);

    const uint8_t f_nested[] = { 0x11, 0x10, 0x02, 0x00, 0x11, 0x08, 0x08, 0x5c };
    uint8_t *outer_ptr = NULL;
    pNdrOutInit(stub, f_nested, &outer_ptr);
    CHECK(outer_ptr != NULL);
    uintptr_t inner_ptr = rd_ptr(outer_ptr, 0);
    CHECK(inner_ptr != 0 && rd_u32((const uint8_t *)inner_ptr, 0) == 0u);

    const uint8_t f_rp_struct16[] = { 0x11, 0x00, 0x02, 0x00, 0x15, 0x03, 0x10, 0x00 };
    uint8_t *struct_ptr = NULL;
    pNdrOutInit(stub, f_rp_struct16, &struct_ptr);
    CHECK(struct_ptr != NULL);
    for (size_t i = 0; i < 16; i++) {
        CHECK(struct_ptr[i] == 0u);
    }
    free_meml_chain(stub, pNdrRpcSsDefaultFree);

    uint8_t arena[64];
    memset(arena, 0x5a, sizeof(arena));
    uintptr_t alloc_ctx[4] = {
        (uintptr_t)arena,
        (uintptr_t)arena,
        (uintptr_t)(arena + 32),
        1u
    };
    wr_ptr(stub, OFF_ALLOC_ALL_NODES, alloc_ctx);
    uint8_t *arena_out = NULL;
    pNdrOutInit(stub, f_rp_struct16, &arena_out);
    CHECK(arena_out != NULL && (uintptr_t)arena_out >= (uintptr_t)arena);
    CHECK((uintptr_t)arena_out + 16 <= (uintptr_t)(arena + 32));
    for (size_t i = 0; i < 16; i++) {
        CHECK(arena_out[i] == 0u);
    }
    wr_ptr(stub, OFF_ALLOC_ALL_NODES, NULL);

    // 5. RpcUserFree: borrowed wire buffer skipped, external buffer freed via validated pfnFree.
    uint8_t async_msg_raw[ASYNC_MSG_SIZE + 2];
    memset(async_msg_raw, 0, sizeof(async_msg_raw));
    uint8_t *async_msg = async_msg_raw + 1;
    wr_u32(async_msg, 0, ASYNC_MSG_SIZE);
    wr_u32(async_msg, 4, ASYNC_MSG_SIG);
    uint8_t *async_stub = async_msg + ASYNC_STUB_OFF;
    wr_ptr(async_stub, OFF_BUFFER_START, wire);
    wr_ptr(async_stub, OFF_BUFFER_END, wire + 32);
    wr_ptr(async_stub, OFF_PFN_FREE, (const void *)(uintptr_t)track_free);

    uint8_t async_state_raw[ASYNC_STATE_SIZE + 2];
    memset(async_state_raw, 0, sizeof(async_state_raw));
    uint8_t *async_state = async_state_raw + 1;
    wr_u32(async_state, 0, ASYNC_STATE_SIZE);
    wr_u32(async_state, 4, ASYNC_STATE_SIG);
    wr_ptr(async_state, 0x10, async_msg);

    g_free_calls = 0;
    g_last_freed = 0;
    pRpcUserFree(async_state, wire + 8);
    CHECK(g_free_calls == 0);

    void *ext_ptr = (void *)(uintptr_t)0x12345678ULL;
    pRpcUserFree(async_state, ext_ptr);
    CHECK(g_free_calls == 1 && g_last_freed == (uintptr_t)ext_ptr);

    // Builtin NdrRpcSsDefaultFree path frees a live heap allocation.
    wr_ptr(async_stub, OFF_PFN_FREE, (const void *)(uintptr_t)pNdrRpcSsDefaultFree);
    void *heap_block = pNdrRpcSsDefaultAllocate(32);
    CHECK(heap_block != NULL);
    pRpcUserFree(async_state, heap_block);

    // Invalid signature does not invoke callback.
    wr_ptr(async_stub, OFF_PFN_FREE, (const void *)(uintptr_t)track_free);
    wr_u32(async_state, 4, 0u);
    pRpcUserFree(async_state, ext_ptr);
    CHECK(g_free_calls == 1);

    // NULL AsyncHandle outside an active server call is a safe no-op.
    pRpcUserFree(NULL, ext_ptr);
    CHECK(g_free_calls == 1);

    CHECK(FreeLibrary(rpc));
    puts("PASS zero_rpcrt4_50");
    return 0;
}
