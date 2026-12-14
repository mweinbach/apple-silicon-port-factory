// Dynamic Win64 guest test for verified guest-local rpcrt4.dll exports
// implemented in crates/win32-rt/src/misc/rpcrt4/ndr132.rs:
//   NdrServerUnmarshall
//   NdrServerMarshall
//   RpcRegisterAsyncInfo
// Also verifies the 7 intentionally withheld Wine 12 rpcrt4.dll stub rows
// remain distinct unresolved thunks without invoking them:
//   NdrpSetRpcSsDefaults, data_from_ndr, data_into_ndr, data_size_ndr,
//   tree_into_ndr, tree_peek_ndr, tree_size_ndr.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define PAGE_STRIDE 0x4000u

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

// Documented RPC / Win32 status & exception codes
#define RPC_OK_                     0L
#define RPC_INVALID_ARG_            87L
#define RPC_ALREADY_LISTENING_      1713L
#define RPC_INVALID_BOUND_          1734u
#define RPC_INTERNAL_ERROR_         1766u
#define RPC_BAD_STUB_DATA_          1783u
#define RPC_INVALID_ASYNC_HANDLE_   1914L
#define RPC_INVALID_ASYNC_CALL_     1915L
#define RPC_ASYNC_PENDING_          997L

// Win64 RPC_MESSAGE / MIDL_STUB_DESC / MIDL_STUB_MESSAGE / RPC_ASYNC_STATE offsets
#define RPC_MSG_SIZE_               0x50u
#define RPC_MSG_HANDLE_             0x00u
#define RPC_MSG_DATA_REP_           0x08u
#define RPC_MSG_BUFFER_             0x10u
#define RPC_MSG_BUFFER_LEN_         0x18u
#define RPC_MSG_PROC_NUM_           0x1cu
#define RPC_MSG_IFACE_INFO_         0x28u
#define RPC_MSG_RESERVED_           0x30u
#define RPC_FLAGS_VALID_BIT_        0x8000u

#define STUB_DESC_SIZE_             0x50u
#define STUB_DESC_IFACE_            0x00u
#define STUB_DESC_ALLOC_            0x08u
#define STUB_DESC_FREE_             0x10u
#define STUB_DESC_FORMAT_TYPES_     0x40u
#define STUB_DESC_VERSION_          0x4cu

#define STUB_MSG_SIZE_              0x190u
#define STUB_RPC_MSG_               0x00u
#define STUB_BUFFER_                0x08u
#define STUB_BUFFER_LENGTH_         0x28u
#define STUB_FULL_PTR_XLAT_         0xb0u
#define STUB_BITFIELDS_             0xc0u
#define STUB_ARG_QUEUE_             0x108u
#define STUB_MEMORY_LIST_           0x138u
#define BITFIELD_HAS_RETURN_        0x08u
#define MEML_SIG_                   0x4d454d4cu

#define ASYNC_STATE_SIZE_           112u
#define ASYNC_EVENT_                40u
#define ASYNC_NOTIFY_TYPE_          44u
#define ASYNC_NOTIFY_HANDLE_        48u
#define RPC_NOTIFY_EVENT_           1u
#define RPC_NOTIFY_CALLBACK_        5u

// Target rpcrt4.dll exports (3 verified exports)
typedef int  (WINAPI *fn_NdrServerUnmarshall)(void *, void *, void *, const void *, const uint8_t *, void *);
typedef void (WINAPI *fn_NdrServerMarshall)(void *, void *, void *, const uint8_t *);
typedef long (WINAPI *fn_RpcRegisterAsyncInfo)(void *);

// Supporting rpcrt4.dll exports
typedef long  (WINAPI *fn_RpcServerRegisterIf)(void *, const void *, void *);
typedef long  (WINAPI *fn_RpcServerUnregisterIf)(void *, const void *, uint32_t);
typedef long  (WINAPI *fn_RpcServerUseProtseqEpA)(const char *, uint32_t, const char *, void *);
typedef long  (WINAPI *fn_RpcServerListen)(uint32_t, uint32_t, uint32_t);
typedef long  (WINAPI *fn_RpcMgmtStopServerListening)(void *);
typedef long  (WINAPI *fn_RpcMgmtWaitServerListen)(void);
typedef long  (WINAPI *fn_RpcBindingFromStringBindingA)(const char *, void **);
typedef long  (WINAPI *fn_RpcBindingFree)(void **);
typedef long  (WINAPI *fn_I_RpcNegotiateTransferSyntax)(void *);
typedef long  (WINAPI *fn_I_RpcGetBuffer)(void *);
typedef long  (WINAPI *fn_I_RpcSendReceive)(void *);
typedef long  (WINAPI *fn_I_RpcSend)(void *);
typedef long  (WINAPI *fn_I_RpcFreeBuffer)(void *);
typedef long  (WINAPI *fn_RpcAsyncInitializeHandle)(void *, uint32_t);
typedef long  (WINAPI *fn_I_RpcAsyncSetHandle)(void *, void *);
typedef long  (WINAPI *fn_RpcAsyncGetCallStatus)(void *);
typedef long  (WINAPI *fn_RpcAsyncCompleteCall)(void *, void *);
typedef void  (WINAPI *fn_NdrFullPointerXlatFree)(void *);
typedef void  (WINAPI *fn_NdrFreeBuffer)(void *);
typedef void *(WINAPI *fn_NdrRpcSsDefaultAllocate)(size_t);
typedef void  (WINAPI *fn_NdrRpcSsDefaultFree)(void *);
typedef void  (WINAPI *fn_NdrRpcSsDisableAllocate)(void *);
typedef void *(WINAPI *fn_RpcSsAllocate)(size_t);

// Unaligned read/write helpers
static void wr_u16(uint8_t *b, size_t o, uint16_t v) { memcpy(b + o, &v, 2); }
static void wr_u32(uint8_t *b, size_t o, uint32_t v) { memcpy(b + o, &v, 4); }
static uint32_t rd_u32(const uint8_t *b, size_t o) { uint32_t v = 0; memcpy(&v, b + o, 4); return v; }
static void wr_i32(uint8_t *b, size_t o, int32_t v) { memcpy(b + o, &v, 4); }
static int32_t rd_i32(const uint8_t *b, size_t o) { int32_t v = 0; memcpy(&v, b + o, 4); return v; }
static void wr_u64(uint8_t *b, size_t o, uint64_t v) { memcpy(b + o, &v, 8); }
static uint64_t rd_u64(const uint8_t *b, size_t o) { uint64_t v = 0; memcpy(&v, b + o, 8); return v; }
static int64_t rd_i64(const uint8_t *b, size_t o) { int64_t v = 0; memcpy(&v, b + o, 8); return v; }
static void wr_ptr(uint8_t *b, size_t o, const void *p) { uintptr_t v = (uintptr_t)p; memcpy(b + o, &v, 8); }
static uintptr_t rd_ptr(const uint8_t *b, size_t o) { uintptr_t v = 0; memcpy(&v, b + o, 8); return v; }

// ---- Vectored Exception Handler for verifying documented RPC exceptions ----
static volatile DWORD g_expected_exc = 0;
static void *volatile g_caught_addr = NULL;

static LONG CALLBACK catch_rpc_exc(EXCEPTION_POINTERS *ep) {
    if (g_expected_exc && ep->ExceptionRecord->ExceptionCode == g_expected_exc) {
        g_caught_addr = ep->ExceptionRecord->ExceptionAddress;
        g_expected_exc = 0;
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

#define EXPECT_EXC(fn, code, call_expr) do { \
    g_expected_exc = (code); \
    g_caught_addr = NULL; \
    call_expr; \
    CHECK(g_expected_exc == 0 && g_caught_addr == (void *)(fn)); \
} while (0)

// ---- Shared NDR format strings ----
// Type format string:
//   +0:  FC_RP, FC_SIMPLE_POINTER (0x08), FC_LONG (0x08), FC_PAD (0x5c)  -> [in,out] LONG*
//   +4:  FC_UP, FC_SIMPLE_POINTER (0x08), FC_LONG (0x08), FC_PAD (0x5c)  -> [in,out] unique LONG*
//   +8:  FC_RP, FC_SIMPLE_POINTER (0x08), FC_HYPER (0x0b), FC_PAD (0x5c) -> [out] HYPER*
//  +12:  FC_STRUCT (0x15), align=3, size=8, FC_LONG, FC_LONG, FC_END     -> by-value struct { i32, i32 }
static const uint8_t g_type_fmt[20] = {
    0x11, 0x08, 0x08, 0x5c,
    0x12, 0x08, 0x08, 0x5c,
    0x11, 0x08, 0x0b, 0x5c,
    0x15, 0x03, 0x08, 0x00, 0x08, 0x08, 0x5b, 0x00,
};

// -Oi proc format with OI_FULL_PTR_USED | OI_RPCSS_ALLOC_USED | OI_HAS_RPCFLAGS | 0x40 (= 0x4b)
static const uint8_t g_proc_rpcss[38] = {
    0x00, 0x4b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00,
    0x32, 0x00, 0x00, 0x00, // explicit FC_BIND_PRIMITIVE at offset 0
    0x4e, 0x0f,             // slot 0: FC_IGNORE
    0x4e, 0x08,             // slot 1: in FC_LONG
    0x4e, 0x06,             // slot 2: in FC_SHORT
    0x50, 0x01, 0x00, 0x00, // slot 3: [in,out] [ref] LONG*
    0x50, 0x01, 0x04, 0x00, // slot 4: [in,out] [unique] LONG*
    0x51, 0x01, 0x08, 0x00, // slot 5: [out] [ref] HYPER*
    0x4d, 0x01, 0x0c, 0x00, // slot 6: [in] by-value struct { i32, i32 }
    0x53, 0x08,             // slot 7: return FC_LONG
};

// Same -Oi proc format without OI_RPCSS_ALLOC_USED (= 0x49) for default allocator + MEML test
static const uint8_t g_proc_default[38] = {
    0x00, 0x49, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x40, 0x00,
    0x32, 0x00, 0x00, 0x00,
    0x4e, 0x0f,
    0x4e, 0x08,
    0x4e, 0x06,
    0x50, 0x01, 0x00, 0x00,
    0x50, 0x01, 0x04, 0x00,
    0x51, 0x01, 0x08, 0x00,
    0x4d, 0x01, 0x0c, 0x00,
    0x53, 0x08,
};

// ---- Global pointers for authentic ncalrpc server dispatch & callbacks ----
static fn_NdrServerUnmarshall       g_NdrServerUnmarshall;
static fn_NdrServerMarshall         g_NdrServerMarshall;
static fn_NdrFullPointerXlatFree    g_NdrFullPointerXlatFree;
static fn_NdrRpcSsDisableAllocate   g_NdrRpcSsDisableAllocate;
static fn_RpcSsAllocate             g_RpcSsAllocate;
static uint8_t                      g_stub_desc[STUB_DESC_SIZE_];
static volatile uint32_t            g_server_calls = 0;
static volatile uint32_t            g_server_ok = 0;
static volatile uint32_t            g_cb_fired = 0;
static void *volatile               g_cb_state = NULL;

static void WINAPI server_epv_dummy(void) {}

// Authentic ncalrpc server dispatch driven by NdrServerUnmarshall + NdrServerMarshall
static void WINAPI ndr_server_dispatch(void *pRpcMsg) {
    uint8_t stub_raw[STUB_MSG_SIZE_ + 1];
    uint8_t params_raw[8 * 8 + 1];
    memset(stub_raw, 0, sizeof(stub_raw));
    memset(params_raw, 0xaa, sizeof(params_raw));
    uint8_t *stub = stub_raw + 1;
    uint8_t *params = params_raw + 1;

    int has_ret = g_NdrServerUnmarshall(
        NULL, pRpcMsg, stub, g_stub_desc, g_proc_rpcss, params
    );

    int ok = 1;
    if (has_ret != 1) ok = 0;
    if ((rd_u32(stub, STUB_BITFIELDS_) & BITFIELD_HAS_RETURN_) == 0) ok = 0;
    if (rd_ptr(stub, STUB_FULL_PTR_XLAT_) == 0) ok = 0;

    // Verify explicit binding handle & unmarshalled Win64 parameter slots.
    uintptr_t h_msg = rd_ptr((const uint8_t *)pRpcMsg, RPC_MSG_HANDLE_);
    if (rd_ptr(params, 0) != h_msg) ok = 0;
    int64_t in_long = rd_i64(params, 8);
    uint64_t in_short = rd_u64(params, 16);
    uintptr_t p_inout_ref = rd_ptr(params, 24);
    uintptr_t p_inout_uniq = rd_ptr(params, 32);
    uintptr_t p_out_hyper = rd_ptr(params, 40);
    int32_t s_a = rd_i32(params, 48);
    int32_t s_b = rd_i32(params, 52);

    if (in_long != -42 || in_short != 0x1234u) ok = 0;
    if (p_inout_ref == 0 || rd_i32((const uint8_t *)p_inout_ref, 0) != 100) ok = 0;
    if (p_inout_uniq != 0) ok = 0;
    if (p_out_hyper == 0 || rd_u64((const uint8_t *)p_out_hyper, 0) != 0) ok = 0;
    if (s_a != 7 || s_b != 9) ok = 0;

    // Verify OI_RPCSS_ALLOC_USED enabled a live RpcSs stub arena.
    int32_t *arena_unique = (int32_t *)g_RpcSsAllocate(sizeof(int32_t));
    if (arena_unique == NULL) {
        ok = 0;
    } else {
        *arena_unique = (int32_t)(in_long + (int64_t)s_a + (int64_t)s_b + 914); // 888
        wr_ptr(params, 32, arena_unique);
    }

    int32_t updated_ref = 777;
    wr_ptr(params, 24, &updated_ref);
    if (p_out_hyper != 0) {
        wr_u64((uint8_t *)p_out_hyper, 0, 0x0123456789abcdefULL);
    }
    wr_u64(params, 56, 0x55aa1234ULL);

    g_NdrServerMarshall(NULL, NULL, stub, g_proc_rpcss);
    if (rd_ptr(stub, STUB_ARG_QUEUE_) != 0) ok = 0;

    void *xlat = (void *)rd_ptr(stub, STUB_FULL_PTR_XLAT_);
    g_NdrFullPointerXlatFree(xlat);
    g_NdrRpcSsDisableAllocate(stub);

    if (ok) g_server_ok++;
    g_server_calls++;
}

static void WINAPI async_notify_cb(void *state, void *ctx, int ev) {
    (void)ctx;
    (void)ev;
    g_cb_state = state;
    g_cb_fired++;
}

// ---- Guest COM IRpcChannelBuffer & CInterfaceStubVtbl for OI_OBJECT_PROC test ----
typedef struct FakeChannel {
    const void *const *vtbl;
    uint32_t dest_ctx_calls;
    uint32_t get_buf_calls;
    uint32_t reentry_ok;
    uint8_t *stub_for_reentry;
    uint8_t  reply_buf[64];
} FakeChannel;

static long WINAPI chan_qi(FakeChannel *self, const void *riid, void **ppv) {
    (void)self; (void)riid; (void)ppv;
    return (long)0x80004002UL;
}
static uint32_t WINAPI chan_addref(FakeChannel *self) { (void)self; return 2u; }
static uint32_t WINAPI chan_release(FakeChannel *self) { (void)self; return 1u; }
static long WINAPI chan_get_buffer(FakeChannel *self, uint8_t *pMsg, const void *riid) {
    (void)riid;
    self->get_buf_calls++;
    // Re-entering NdrServerMarshall inside GetBuffer must NOT deadlock and must
    // raise RPC_X_BAD_STUB_DATA because the server queue was already consumed.
    g_expected_exc = RPC_BAD_STUB_DATA_;
    g_caught_addr = NULL;
    g_NdrServerMarshall(NULL, NULL, self->stub_for_reentry, NULL);
    if (g_expected_exc == 0 && g_caught_addr == (void *)g_NdrServerMarshall) {
        self->reentry_ok = 1u;
    }
    uint32_t req_len = rd_u32(pMsg, RPC_MSG_BUFFER_LEN_);
    if (req_len > sizeof(self->reply_buf)) {
        return (long)0x8007000eUL;
    }
    wr_ptr(pMsg, RPC_MSG_BUFFER_, self->reply_buf);
    wr_u32(pMsg, RPC_MSG_BUFFER_LEN_, (uint32_t)sizeof(self->reply_buf));
    return 0L;
}
static long WINAPI chan_send_recv(FakeChannel *self, void *m, uint32_t *s) {
    (void)self; (void)m; (void)s;
    return (long)0x80004001UL;
}
static long WINAPI chan_free_buf(FakeChannel *self, void *m) {
    (void)self; (void)m;
    return 0L;
}
static long WINAPI chan_get_dest_ctx(FakeChannel *self, uint32_t *dest, void **ctx) {
    self->dest_ctx_calls++;
    if (dest) *dest = 3u; // MSHCTX_INPROC
    if (ctx) *ctx = (void *)(uintptr_t)0x1357u;
    return 0L;
}
static long WINAPI chan_is_connected(FakeChannel *self) {
    (void)self;
    return 0L;
}

static const void *const g_chan_vtbl[8] = {
    (const void *)chan_qi,
    (const void *)chan_addref,
    (const void *)chan_release,
    (const void *)chan_get_buffer,
    (const void *)chan_send_recv,
    (const void *)chan_free_buf,
    (const void *)chan_get_dest_ctx,
    (const void *)chan_is_connected,
};

static void free_meml_chain(uint8_t *stub, fn_NdrRpcSsDefaultFree pFree) {
    uintptr_t node = rd_ptr(stub, STUB_MEMORY_LIST_);
    while (node != 0) {
        const uint8_t *n = (const uint8_t *)node;
        uint32_t sig = rd_u32(n, 0);
        uint32_t stored = rd_u32(n, 4);
        uintptr_t prev = rd_ptr(n, 16);
        if (sig == MEML_SIG_ && stored <= node) {
            pFree((void *)(node - stored));
        }
        node = prev;
    }
    wr_ptr(stub, STUB_MEMORY_LIST_, NULL);
}

static void fill_request_wire(uint8_t *buf) {
    memset(buf, 0, 24u);
    wr_i32(buf, 0u, -42);
    wr_u16(buf, 4u, 0x1234u);
    wr_i32(buf, 8u, 100);
    wr_u32(buf, 12u, 0u); // NULL unique pointer
    wr_i32(buf, 16u, 7);
    wr_i32(buf, 20u, 9);
}

static int reply_wire_ok(const uint8_t *reply, uint32_t len) {
    return reply != NULL &&
           len == 28u &&
           rd_i32(reply, 0u) == 777 &&
           rd_u32(reply, 4u) != 0u &&
           rd_i32(reply, 8u) == 888 &&
           rd_u64(reply, 16u) == 0x0123456789abcdefULL &&
           rd_u32(reply, 24u) == 0x55aa1234u;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(k32 != NULL && rpc != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(rpc));

    // First probe a scoped Wine 12 exception export before touching other new APIs.
    GET(rpc, fn_RpcRegisterAsyncInfo, RpcRegisterAsyncInfo);
    CHECK(pRpcRegisterAsyncInfo(NULL) == RPC_INVALID_ASYNC_HANDLE_);

    GET(rpc, fn_NdrServerUnmarshall, NdrServerUnmarshall);
    GET(rpc, fn_NdrServerMarshall, NdrServerMarshall);
    CHECK((void *)pNdrServerUnmarshall != (void *)pNdrServerMarshall);
    CHECK((void *)pNdrServerUnmarshall != (void *)pRpcRegisterAsyncInfo);
    CHECK((void *)pNdrServerMarshall != (void *)pRpcRegisterAsyncInfo);

    // Verify the 7 intentionally withheld Wine 12 rpcrt4.dll stub rows still
    // resolve to distinct non-NULL thunks without invoking them.
    static const char *const k_withheld[7] = {
        "NdrpSetRpcSsDefaults",
        "data_from_ndr",
        "data_into_ndr",
        "data_size_ndr",
        "tree_into_ndr",
        "tree_peek_ndr",
        "tree_size_ndr",
    };
    FARPROC withheld[7];
    for (size_t i = 0; i < 7u; i++) {
        withheld[i] = GetProcAddress(rpc, k_withheld[i]);
        CHECK(withheld[i] != NULL);
        CHECK((void *)withheld[i] != (void *)pNdrServerUnmarshall);
        CHECK((void *)withheld[i] != (void *)pNdrServerMarshall);
        CHECK((void *)withheld[i] != (void *)pRpcRegisterAsyncInfo);
        for (size_t j = 0; j < i; j++) {
            CHECK((void *)withheld[i] != (void *)withheld[j]);
        }
    }

    GET(rpc, fn_RpcServerRegisterIf, RpcServerRegisterIf);
    GET(rpc, fn_RpcServerUnregisterIf, RpcServerUnregisterIf);
    GET(rpc, fn_RpcServerUseProtseqEpA, RpcServerUseProtseqEpA);
    GET(rpc, fn_RpcServerListen, RpcServerListen);
    GET(rpc, fn_RpcMgmtStopServerListening, RpcMgmtStopServerListening);
    GET(rpc, fn_RpcMgmtWaitServerListen, RpcMgmtWaitServerListen);
    GET(rpc, fn_RpcBindingFromStringBindingA, RpcBindingFromStringBindingA);
    GET(rpc, fn_RpcBindingFree, RpcBindingFree);
    GET(rpc, fn_I_RpcNegotiateTransferSyntax, I_RpcNegotiateTransferSyntax);
    GET(rpc, fn_I_RpcGetBuffer, I_RpcGetBuffer);
    GET(rpc, fn_I_RpcSendReceive, I_RpcSendReceive);
    GET(rpc, fn_I_RpcSend, I_RpcSend);
    GET(rpc, fn_I_RpcFreeBuffer, I_RpcFreeBuffer);
    GET(rpc, fn_RpcAsyncInitializeHandle, RpcAsyncInitializeHandle);
    GET(rpc, fn_I_RpcAsyncSetHandle, I_RpcAsyncSetHandle);
    GET(rpc, fn_RpcAsyncGetCallStatus, RpcAsyncGetCallStatus);
    GET(rpc, fn_RpcAsyncCompleteCall, RpcAsyncCompleteCall);
    GET(rpc, fn_NdrFullPointerXlatFree, NdrFullPointerXlatFree);
    GET(rpc, fn_NdrFreeBuffer, NdrFreeBuffer);
    GET(rpc, fn_NdrRpcSsDefaultAllocate, NdrRpcSsDefaultAllocate);
    GET(rpc, fn_NdrRpcSsDefaultFree, NdrRpcSsDefaultFree);
    GET(rpc, fn_NdrRpcSsDisableAllocate, NdrRpcSsDisableAllocate);
    GET(rpc, fn_RpcSsAllocate, RpcSsAllocate);

    g_NdrServerUnmarshall = pNdrServerUnmarshall;
    g_NdrServerMarshall = pNdrServerMarshall;
    g_NdrFullPointerXlatFree = pNdrFullPointerXlatFree;
    g_NdrRpcSsDisableAllocate = pNdrRpcSsDisableAllocate;
    g_RpcSsAllocate = pRpcSsAllocate;

    PVOID veh = AddVectoredExceptionHandler(1u, catch_rpc_exc);
    CHECK(veh != NULL);

    // ------------------------------------------------------------------
    // 1. Authentic in-process ncalrpc server dispatch (sync + async)
    //    exercising NdrServerUnmarshall, NdrServerMarshall, OI_RPCSS_ALLOC_USED,
    //    OI_FULL_PTR_USED, and RpcRegisterAsyncInfo on odd-aligned (+1) state.
    // ------------------------------------------------------------------
    static void *dispatch_fns[1];
    static uintptr_t dispatch_table[3];
    static void *epv_fns[1];
    dispatch_fns[0] = (void *)ndr_server_dispatch;
    dispatch_table[0] = 1u;
    dispatch_table[1] = (uintptr_t)dispatch_fns;
    dispatch_table[2] = 0u;
    epv_fns[0] = (void *)server_epv_dummy;

    uint8_t iface[96];
    memset(iface, 0, sizeof(iface));
    wr_u32(iface, 0u, 96u);
    static const uint8_t if_id[20] = {
        0x32, 0x01, 0x13, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
        1, 0, 0, 0
    };
    static const uint8_t ndr32_syntax[20] = {
        0x04, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11,
        0x9f, 0xe8, 0x08, 0x00, 0x2b, 0x10, 0x48, 0x60,
        2, 0, 0, 0
    };
    memcpy(iface + 4, if_id, 20);
    memcpy(iface + 24, ndr32_syntax, 20);
    wr_ptr(iface, 48u, dispatch_table);
    wr_ptr(iface, 72u, epv_fns);

    memset(g_stub_desc, 0, sizeof(g_stub_desc));
    wr_ptr(g_stub_desc, STUB_DESC_IFACE_, iface);
    wr_ptr(g_stub_desc, STUB_DESC_ALLOC_, (const void *)pNdrRpcSsDefaultAllocate);
    wr_ptr(g_stub_desc, STUB_DESC_FREE_, (const void *)pNdrRpcSsDefaultFree);
    wr_ptr(g_stub_desc, STUB_DESC_FORMAT_TYPES_, g_type_fmt);
    wr_u32(g_stub_desc, STUB_DESC_VERSION_, 0x00050002u);

    CHECK(pRpcServerRegisterIf(iface, NULL, NULL) == RPC_OK_);
    CHECK(pRpcServerUseProtseqEpA("ncalrpc", 10u, "zero_ndr132_ep", NULL) == RPC_OK_);
    long listen_rc = pRpcServerListen(1u, 10u, 1u);
    CHECK(listen_rc == RPC_OK_ || listen_rc == RPC_ALREADY_LISTENING_);

    void *binding = NULL;
    CHECK(pRpcBindingFromStringBindingA("ncalrpc:[zero_ndr132_ep]", &binding) == RPC_OK_);
    CHECK(binding != NULL);

    uint8_t cmsg[RPC_MSG_SIZE_];
    memset(cmsg, 0, sizeof(cmsg));
    wr_ptr(cmsg, RPC_MSG_HANDLE_, binding);
    wr_u32(cmsg, RPC_MSG_DATA_REP_, 0x10u);
    wr_u32(cmsg, RPC_MSG_BUFFER_LEN_, 24u);
    wr_u32(cmsg, RPC_MSG_PROC_NUM_, RPC_FLAGS_VALID_BIT_);
    wr_ptr(cmsg, RPC_MSG_IFACE_INFO_, iface);

    CHECK(pI_RpcNegotiateTransferSyntax(cmsg) == RPC_OK_);
    CHECK(pI_RpcGetBuffer(cmsg) == RPC_OK_);
    uint8_t *req_buf = (uint8_t *)rd_ptr(cmsg, RPC_MSG_BUFFER_);
    CHECK(req_buf != NULL);
    fill_request_wire(req_buf);

    // 1a. Synchronous call through NdrServerUnmarshall + NdrServerMarshall
    CHECK(pI_RpcSendReceive(cmsg) == RPC_OK_);
    CHECK(g_server_calls == 1u && g_server_ok == 1u);
    CHECK(reply_wire_ok((const uint8_t *)rd_ptr(cmsg, RPC_MSG_BUFFER_), rd_u32(cmsg, RPC_MSG_BUFFER_LEN_)));

    // 1b. Async call: RpcRegisterAsyncInfo updates Event1 -> Event2 on odd-aligned (+1) state
    HANDLE ev1 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev2 = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev1 != NULL && ev2 != NULL);

    uint8_t async_raw[ASYNC_STATE_SIZE_ + 1];
    memset(async_raw, 0, sizeof(async_raw));
    uint8_t *astate = async_raw + 1;
    CHECK(pRpcRegisterAsyncInfo(astate) == RPC_INVALID_ASYNC_HANDLE_);
    CHECK(pRpcAsyncInitializeHandle(astate, ASYNC_STATE_SIZE_) == RPC_OK_);
    CHECK(pRpcRegisterAsyncInfo(astate) == RPC_INVALID_ASYNC_HANDLE_);

    wr_u32(cmsg, RPC_MSG_BUFFER_LEN_, 24u);
    fill_request_wire((uint8_t *)rd_ptr(cmsg, RPC_MSG_BUFFER_));

    wr_u32(astate, ASYNC_NOTIFY_TYPE_, RPC_NOTIFY_EVENT_);
    wr_ptr(astate, ASYNC_NOTIFY_HANDLE_, ev1);
    CHECK(pI_RpcAsyncSetHandle(cmsg, astate) == RPC_OK_);
    CHECK(pRpcAsyncGetCallStatus(astate) == RPC_ASYNC_PENDING_);

    // Invalid NotificationType must fail with ERROR_INVALID_PARAMETER without corrupting live ev1.
    wr_u32(astate, ASYNC_NOTIFY_TYPE_, 99u);
    CHECK(pRpcRegisterAsyncInfo(astate) == RPC_INVALID_ARG_);

    // Switch live notification to ev2 via RpcRegisterAsyncInfo.
    wr_u32(astate, ASYNC_NOTIFY_TYPE_, RPC_NOTIFY_EVENT_);
    wr_ptr(astate, ASYNC_NOTIFY_HANDLE_, ev2);
    CHECK(pRpcRegisterAsyncInfo(astate) == RPC_OK_);

    CHECK(pI_RpcSend(cmsg) == RPC_OK_);
    CHECK(g_server_calls == 2u && g_server_ok == 2u);
    CHECK(WaitForSingleObject(ev1, 0u) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(ev2, 0u) == WAIT_OBJECT_0);
    CHECK(pRpcAsyncGetCallStatus(astate) == RPC_OK_);

    // Already-completed call rejects RpcRegisterAsyncInfo with RPC_S_INVALID_ASYNC_CALL.
    wr_ptr(astate, ASYNC_NOTIFY_HANDLE_, ev1);
    CHECK(pRpcRegisterAsyncInfo(astate) == RPC_INVALID_ASYNC_CALL_);

    CHECK(pRpcAsyncCompleteCall(astate, NULL) == RPC_OK_);
    CHECK(pRpcRegisterAsyncInfo(astate) == RPC_INVALID_ASYNC_HANDLE_);
    CHECK(reply_wire_ok((const uint8_t *)rd_ptr(cmsg, RPC_MSG_BUFFER_), rd_u32(cmsg, RPC_MSG_BUFFER_LEN_)));

    // 1c. Async call: RpcRegisterAsyncInfo updates Event -> guest Callback
    CHECK(ResetEvent(ev1));
    wr_u32(cmsg, RPC_MSG_BUFFER_LEN_, 24u);
    fill_request_wire((uint8_t *)rd_ptr(cmsg, RPC_MSG_BUFFER_));
    wr_u32(astate, ASYNC_NOTIFY_TYPE_, RPC_NOTIFY_EVENT_);
    wr_ptr(astate, ASYNC_NOTIFY_HANDLE_, ev1);
    CHECK(pI_RpcAsyncSetHandle(cmsg, astate) == RPC_OK_);

    wr_u32(astate, ASYNC_NOTIFY_TYPE_, RPC_NOTIFY_CALLBACK_);
    wr_ptr(astate, ASYNC_NOTIFY_HANDLE_, (const void *)async_notify_cb);
    CHECK(pRpcRegisterAsyncInfo(astate) == RPC_OK_);
    g_cb_fired = 0u;
    g_cb_state = NULL;
    CHECK(pI_RpcSend(cmsg) == RPC_OK_);
    CHECK(g_server_calls == 3u && g_server_ok == 3u);
    CHECK(g_cb_fired == 1u && g_cb_state == (void *)astate);
    CHECK(WaitForSingleObject(ev1, 0u) == WAIT_TIMEOUT);
    CHECK(pRpcAsyncCompleteCall(astate, NULL) == RPC_OK_);
    CHECK(reply_wire_ok((const uint8_t *)rd_ptr(cmsg, RPC_MSG_BUFFER_), rd_u32(cmsg, RPC_MSG_BUFFER_LEN_)));

    CHECK(pI_RpcFreeBuffer(cmsg) == RPC_OK_);
    CHECK(CloseHandle(ev1));
    CHECK(CloseHandle(ev2));

    // ------------------------------------------------------------------
    // 2. Direct odd-aligned (+1) non-channel roundtrip (default allocator + MEML)
    // ------------------------------------------------------------------
    uint8_t d_wire[24];
    fill_request_wire(d_wire);
    uint8_t d_rpc_raw[RPC_MSG_SIZE_ + 1];
    uint8_t d_stub_raw[STUB_MSG_SIZE_ + 1];
    uint8_t d_params_raw[8 * 8 + 1];
    memset(d_rpc_raw, 0, sizeof(d_rpc_raw));
    memset(d_stub_raw, 0, sizeof(d_stub_raw));
    memset(d_params_raw, 0xaa, sizeof(d_params_raw));
    uint8_t *d_rpc = d_rpc_raw + 1;
    uint8_t *d_stub = d_stub_raw + 1;
    uint8_t *d_params = d_params_raw + 1;

    wr_ptr(d_rpc, RPC_MSG_HANDLE_, binding);
    wr_u32(d_rpc, RPC_MSG_DATA_REP_, 0x10u);
    wr_ptr(d_rpc, RPC_MSG_BUFFER_, d_wire);
    wr_u32(d_rpc, RPC_MSG_BUFFER_LEN_, sizeof(d_wire));

    CHECK(pNdrServerUnmarshall(NULL, d_rpc, d_stub, g_stub_desc, g_proc_default, d_params) == 1);
    CHECK(rd_ptr(d_params, 0u) == (uintptr_t)binding);
    CHECK(rd_i64(d_params, 8u) == -42);
    CHECK(rd_u64(d_params, 16u) == 0x1234u);
    CHECK(rd_ptr(d_params, 24u) != 0u && rd_i32((const uint8_t *)rd_ptr(d_params, 24u), 0u) == 100);
    CHECK(rd_ptr(d_params, 32u) == 0u);
    uintptr_t d_out_hyper = rd_ptr(d_params, 40u);
    CHECK(d_out_hyper != 0u && rd_u64((const uint8_t *)d_out_hyper, 0u) == 0u);
    CHECK(rd_i32(d_params, 48u) == 7 && rd_i32(d_params, 52u) == 9);

    int32_t d_ref_val = 777;
    int32_t d_uniq_val = 888;
    wr_ptr(d_params, 24u, &d_ref_val);
    wr_ptr(d_params, 32u, &d_uniq_val);
    wr_u64((uint8_t *)d_out_hyper, 0u, 0x0123456789abcdefULL);
    wr_u64(d_params, 56u, 0x55aa1234ULL);

    pNdrServerMarshall(NULL, NULL, d_stub, g_proc_default);
    CHECK(rd_ptr(d_stub, STUB_ARG_QUEUE_) == 0u);
    CHECK(reply_wire_ok((const uint8_t *)rd_ptr(d_rpc, RPC_MSG_BUFFER_), rd_u32(d_rpc, RPC_MSG_BUFFER_LEN_)));

    // Second NdrServerMarshall on consumed queue raises RPC_X_BAD_STUB_DATA.
    EXPECT_EXC(
        pNdrServerMarshall,
        RPC_BAD_STUB_DATA_,
        pNdrServerMarshall(NULL, NULL, d_stub, g_proc_default)
    );

    pNdrFullPointerXlatFree((void *)rd_ptr(d_stub, STUB_FULL_PTR_XLAT_));
    free_meml_chain(d_stub, pNdrRpcSsDefaultFree);
    pNdrFreeBuffer(d_stub);

    // ------------------------------------------------------------------
    // 3. COM OI_OBJECT_PROC + guest IRpcChannelBuffer callbacks + big-endian
    //    NdrConvert + re-entrant NdrServerMarshall inside GetBuffer
    // ------------------------------------------------------------------
    FakeChannel chan;
    memset(&chan, 0, sizeof(chan));
    chan.vtbl = g_chan_vtbl;

    // CInterfaceStubVtbl = CInterfaceStubHeader (32B: piid at +0) + IRpcStubBufferVtbl
    uint8_t iid_bytes[16];
    memset(iid_bytes, 0x42, sizeof(iid_bytes));
    uintptr_t stub_vtbl_mem[12];
    memset(stub_vtbl_mem, 0, sizeof(stub_vtbl_mem));
    stub_vtbl_mem[0] = (uintptr_t)iid_bytes;
    void *com_stub_obj = &stub_vtbl_mem[4];

    static const uint8_t proc_obj[10] = {
        0x33, 0x44, 0x03, 0x00, 0x18, 0x00, // OI_OBJECT_PROC | 0x40
        0x4e, 0x09,                         // in ULONG
        0x53, 0x08,                         // return LONG (HRESULT)
    };
    uint8_t be_wire[8] = { 0x11, 0x22, 0x33, 0x44, 0, 0, 0, 0 }; // big-endian 0x11223344
    uint8_t o_rpc[RPC_MSG_SIZE_];
    uint8_t o_stub[STUB_MSG_SIZE_];
    uint64_t o_params[4];
    memset(o_rpc, 0, sizeof(o_rpc));
    memset(o_stub, 0, sizeof(o_stub));
    o_params[0] = 0xdeadbeef00000001ULL; // This pointer must remain intact
    o_params[1] = 0xaaaaaaaaaaaaaaaaULL;
    o_params[2] = 0xaaaaaaaaaaaaaaaaULL;
    o_params[3] = 0xaaaaaaaaaaaaaaaaULL;
    chan.stub_for_reentry = o_stub;

    wr_u32(o_rpc, RPC_MSG_DATA_REP_, 0x00000000u); // big-endian ASCII IEEE -> triggers NdrConvert
    wr_ptr(o_rpc, RPC_MSG_BUFFER_, be_wire);
    wr_u32(o_rpc, RPC_MSG_BUFFER_LEN_, 4u);

    CHECK(pNdrServerUnmarshall(&chan, o_rpc, o_stub, g_stub_desc, proc_obj, o_params) == 1);
    CHECK(chan.dest_ctx_calls == 1u);
    CHECK(o_params[0] == 0xdeadbeef00000001ULL);
    CHECK((uint32_t)o_params[1] == 0x11223344u);

    o_params[2] = 0x00000001ULL; // S_FALSE
    pNdrServerMarshall(&com_stub_obj, &chan, o_stub, proc_obj);
    CHECK(chan.get_buf_calls == 1u);
    CHECK(chan.reentry_ok == 1u);
    CHECK(rd_u32(o_rpc, RPC_MSG_BUFFER_LEN_) == 4u);
    CHECK(rd_u32(chan.reply_buf, 0u) == 0x00000001u);

    // ------------------------------------------------------------------
    // 4. Negative cases: NULL, overlap, truncation, invalid codes, token tamper
    // ------------------------------------------------------------------
    static const uint8_t proc_simple_in[8] = { 0x33, 0x40, 0x00, 0x00, 0x08, 0x00, 0x4e, 0x08 };
    static const uint8_t proc_bad_base[8]  = { 0x33, 0x40, 0x00, 0x00, 0x08, 0x00, 0x4e, 0xfe };
    static const uint8_t type_bad_out[6]   = { 0x11, 0x00, 0x02, 0x00, 0x22, 0x5c };
    static const uint8_t proc_bad_out[10]  = { 0x33, 0x40, 0x00, 0x00, 0x08, 0x00, 0x51, 0x01, 0x00, 0x00 };

    uint8_t bad_desc[STUB_DESC_SIZE_];
    memcpy(bad_desc, g_stub_desc, sizeof(bad_desc));
    wr_ptr(bad_desc, STUB_DESC_FORMAT_TYPES_, type_bad_out);

    uint8_t n_rpc[RPC_MSG_SIZE_];
    uint8_t n_stub[STUB_MSG_SIZE_];
    uint64_t n_params[4];
    uint8_t wire4[4] = { 1, 2, 3, 4 };
    memset(n_rpc, 0, sizeof(n_rpc));
    memset(n_stub, 0, sizeof(n_stub));
    wr_u32(n_rpc, RPC_MSG_DATA_REP_, 0x10u);
    wr_ptr(n_rpc, RPC_MSG_BUFFER_, wire4);
    wr_u32(n_rpc, RPC_MSG_BUFFER_LEN_, 4u);

    EXPECT_EXC(
        pNdrServerUnmarshall,
        RPC_BAD_STUB_DATA_,
        (void)pNdrServerUnmarshall(NULL, NULL, n_stub, g_stub_desc, proc_simple_in, n_params)
    );
    EXPECT_EXC(
        pNdrServerUnmarshall,
        RPC_BAD_STUB_DATA_,
        (void)pNdrServerUnmarshall(NULL, n_rpc, NULL, g_stub_desc, proc_simple_in, n_params)
    );
    EXPECT_EXC(
        pNdrServerUnmarshall,
        RPC_BAD_STUB_DATA_,
        (void)pNdrServerUnmarshall(NULL, n_rpc, n_stub, g_stub_desc, proc_simple_in, n_stub + 8u)
    );
    EXPECT_EXC(
        pNdrServerMarshall,
        RPC_BAD_STUB_DATA_,
        pNdrServerMarshall(NULL, NULL, NULL, proc_simple_in)
    );

    // Truncated wire buffer raises RPC_X_BAD_STUB_DATA
    wr_u32(n_rpc, RPC_MSG_BUFFER_LEN_, 2u);
    EXPECT_EXC(
        pNdrServerUnmarshall,
        RPC_BAD_STUB_DATA_,
        (void)pNdrServerUnmarshall(NULL, n_rpc, n_stub, g_stub_desc, proc_simple_in, n_params)
    );
    CHECK(rd_ptr(n_stub, STUB_ARG_QUEUE_) == 0u);

    // Unknown basetype raises RPC_S_INTERNAL_ERROR (1766)
    wr_u32(n_rpc, RPC_MSG_BUFFER_LEN_, 4u);
    EXPECT_EXC(
        pNdrServerUnmarshall,
        RPC_INTERNAL_ERROR_,
        (void)pNdrServerUnmarshall(NULL, n_rpc, n_stub, g_stub_desc, proc_bad_base, n_params)
    );

    // [out] conformant string without conformance raises RPC_S_INVALID_BOUND (1734)
    EXPECT_EXC(
        pNdrServerUnmarshall,
        RPC_INVALID_BOUND_,
        (void)pNdrServerUnmarshall(NULL, n_rpc, n_stub, bad_desc, proc_bad_out, n_params)
    );

    // pArgQueue token tampering rejected cleanly; restoring original token succeeds
    wr_ptr(n_rpc, RPC_MSG_HANDLE_, binding);
    CHECK(pNdrServerUnmarshall(NULL, n_rpc, n_stub, g_stub_desc, proc_simple_in, n_params) == 0);
    uintptr_t live_tok = rd_ptr(n_stub, STUB_ARG_QUEUE_);
    CHECK(live_tok != 0u);
    wr_ptr(n_stub, STUB_ARG_QUEUE_, (const void *)(live_tok ^ 1u));
    EXPECT_EXC(
        pNdrServerMarshall,
        RPC_BAD_STUB_DATA_,
        pNdrServerMarshall(NULL, NULL, n_stub, proc_simple_in)
    );
    wr_ptr(n_stub, STUB_ARG_QUEUE_, (const void *)live_tok);
    pNdrServerMarshall(NULL, NULL, n_stub, proc_simple_in);
    pNdrFreeBuffer(n_stub);

    // ------------------------------------------------------------------
    // 5. Guard pages (0x4000 stride): PAGE_NOACCESS & PAGE_READONLY
    // ------------------------------------------------------------------
    uint8_t *guard = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(guard != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    uint8_t *straddle = guard + PAGE_STRIDE - 16u;

    EXPECT_EXC(
        pNdrServerUnmarshall,
        RPC_BAD_STUB_DATA_,
        (void)pNdrServerUnmarshall(NULL, n_rpc, straddle, g_stub_desc, proc_simple_in, n_params)
    );
    EXPECT_EXC(
        pNdrServerMarshall,
        RPC_BAD_STUB_DATA_,
        pNdrServerMarshall(NULL, NULL, straddle, proc_simple_in)
    );
    CHECK(pRpcRegisterAsyncInfo(straddle) == RPC_INVALID_ASYNC_HANDLE_);

    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    EXPECT_EXC(
        pNdrServerUnmarshall,
        RPC_BAD_STUB_DATA_,
        (void)pNdrServerUnmarshall(NULL, n_rpc, guard, g_stub_desc, proc_simple_in, n_params)
    );
    EXPECT_EXC(
        pNdrServerMarshall,
        RPC_BAD_STUB_DATA_,
        pNdrServerMarshall(NULL, NULL, guard, proc_simple_in)
    );
    CHECK(pRpcRegisterAsyncInfo(guard) == RPC_INVALID_ASYNC_HANDLE_);

    CHECK(VirtualFree(guard, 0u, MEM_RELEASE));
    CHECK(RemoveVectoredExceptionHandler(veh) != 0);

    CHECK(pRpcBindingFree(&binding) == RPC_OK_);
    if (listen_rc == RPC_OK_) {
        CHECK(pRpcMgmtStopServerListening(NULL) == RPC_OK_);
        (void)pRpcMgmtWaitServerListen();
    }
    CHECK(pRpcServerUnregisterIf(iface, NULL, 0u) == RPC_OK_);
    CHECK(FreeLibrary(rpc));
    puts("PASS zero_ndr132");
    return 0;
}
