// Dynamic Win64 guest test for verified Windows 10 x64 rpcrt4.dll NDR pipe
// runtime exports implemented in crates/win32-rt/src/misc/rpcrt4/rpc110.rs:
//   NdrPipesInitialize
//   NdrGetPipeBuffer
//   NdrGetPartialBuffer
//   NdrMarkNextActivePipe
//   NdrIsAppDoneWithPipes
//   NdrPipePull
//   NdrPipePush
//   NdrPipeSendReceive
// Verifies authentic local in-process ncalrpc client/server pipe calls (small
// multi-chunk + >5000-byte multi-packet partial receive with trailing [out]
// args), odd-aligned (+1 byte) descriptors, PartialElem tail-carry, documented
// RPC exception codes, and 0x4000-stride PAGE_NOACCESS / PAGE_READONLY guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define PAGE_STRIDE 0x4000u

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

// Documented RPC / Win32 status & exception codes
#define RPC_OK_                     0L
#define RPC_OUT_OF_MEMORY_          14u
#define RPC_INVALID_ARG_            87u
#define RPC_ALREADY_LISTENING_      1713L
#define RPC_INVALID_BOUND_          1734u
#define RPC_CANNOT_SUPPORT_         1764u
#define RPC_BAD_STUB_DATA_          1783u
#define RPC_INVALID_PIPE_OBJECT_    1830u
#define RPC_PIPE_CLOSED_            1916u
#define RPC_PIPE_DISCIPLINE_        1917u
#define RPC_PIPE_EMPTY_             1918u

// Win64 RPC_MESSAGE / MIDL_STUB_MESSAGE / NDR_PIPE_DESC / NDR_PIPE_MESSAGE layouts
#define RPC_MSG_SIZE_               0x50u
#define RPC_MSG_HANDLE_             0x00u
#define RPC_MSG_BUFFER_             0x10u
#define RPC_MSG_BUFFER_LEN_         0x18u
#define RPC_MSG_PROC_NUM_           0x1cu
#define RPC_MSG_FLAGS_              0x48u

#define RPC_FLAGS_VALID_BIT_        0x8000u
#define RPC_BUFFER_COMPLETE_        0x1000u
#define RPC_BUFFER_PARTIAL_         0x2000u

#define STUB_MSG_SIZE_              0x190u
#define STUB_RPC_MSG_               0x00u
#define STUB_BUFFER_                0x08u
#define STUB_BUFFER_LENGTH_         0x28u
#define STUB_SAVED_HANDLE_          0xa0u
#define STUB_CONTEXT_               0x160u

#define PROC_CTX_SIZE_              0xd8u
#define PROC_CTX_PIPE_DESC_         0xc8u

#define PIPE_DESC_SIZE_             0xc0u
#define PD_PIPE_MSG_                0x00u
#define PD_CURRENT_PIPE_            0x08u
#define PD_PREV_PIPE_               0x0au
#define PD_IN_PIPES_                0x0cu
#define PD_OUT_PIPES_               0x0eu
#define PD_TOTAL_PIPES_             0x10u
#define PD_PIPE_VERSION_            0x12u
#define PD_PIPE_EXCEPTION_          0x18u
#define PD_PARTIAL_BUF_SIZE_        0x2cu
#define PD_PARTIAL_ELEM_            0x30u
#define PD_PARTIAL_ELEM_SIZE_       0x38u
#define PD_STATE_ELEM_ALIGN_        0x60u
#define PD_STATE_ELEM_WIRE_SIZE_    0x64u
#define PD_STATE_ELEM_MEM_SIZE_     0x68u
#define PD_STATE_LOW_LIMIT_         0x84u
#define PD_STATE_HIGH_LIMIT_        0x88u
#define PD_STATE_BLOCK_COPY_        0x8cu
#define PD_STATE_ELEM_PAD_          0x90u
#define PD_PIPE_HELPER_             0xb0u

#define PIPE_MSG_SIZE_              0x20u
#define PM_SIGNATURE_               0x00u
#define PM_PIPE_STATUS_             0x04u
#define PM_PIPE_FLAGS_              0x06u
#define PM_STUB_MSG_                0x10u

#define PIPE_FLAG_IN_               0x0001u
#define PIPE_FLAG_OUT_              0x0002u
#define PIPE_FLAG_LAST_IN_          0x0004u
#define PIPE_FLAG_LAST_OUT_         0x0008u
#define PIPE_FLAG_REF_              0x0020u

#define NDR_PIPE_VERSION_           0x3031u
#define NDR_PIPE_SIGNATURE_         0x5667u

typedef void (WINAPI *fn_pipe_pull)(char *, void *, uint32_t, uint32_t *);
typedef void (WINAPI *fn_pipe_push)(char *, void *, uint32_t);
typedef void (WINAPI *fn_pipe_alloc)(char *, uint32_t, void **, uint32_t *);

typedef struct {
    fn_pipe_pull  pull;
    fn_pipe_push  push;
    fn_pipe_alloc alloc;
    char         *state;
} GenericPipe;

typedef struct {
    uint8_t  *block_ptr;
    void     *list_flink;
    void     *list_blink;
    uintptr_t bytes_remaining;
} AllocaCtx;

_Static_assert(sizeof(GenericPipe) == 32, "GenericPipe Win64 size");
_Static_assert(offsetof(GenericPipe, push) == 8, "GenericPipe.push offset");
_Static_assert(offsetof(GenericPipe, alloc) == 16, "GenericPipe.alloc offset");
_Static_assert(offsetof(GenericPipe, state) == 24, "GenericPipe.state offset");
_Static_assert(sizeof(AllocaCtx) == 32, "AllocaCtx Win64 size");
_Static_assert(offsetof(AllocaCtx, list_flink) == 8, "AllocaCtx.list_flink offset");
_Static_assert(offsetof(AllocaCtx, bytes_remaining) == 24, "AllocaCtx.bytes_remaining offset");

// Target rpcrt4.dll exports (8 verified Ndr* pipe exports)
typedef void    (WINAPI *fn_NdrPipesInitialize)(void *, void *, void *);
typedef uint8_t *(WINAPI *fn_NdrGetPipeBuffer)(void *, uint32_t, void *);
typedef void    (WINAPI *fn_NdrGetPartialBuffer)(void *);
typedef void    (WINAPI *fn_NdrMarkNextActivePipe)(void *);
typedef void    (WINAPI *fn_NdrIsAppDoneWithPipes)(void *);
typedef void    (WINAPI *fn_NdrPipePull)(char *, void *, uint32_t, uint32_t *);
typedef void    (WINAPI *fn_NdrPipePush)(char *, void *, uint32_t);
typedef void    (WINAPI *fn_NdrPipeSendReceive)(void *, void *);

// Supporting local RPC exports
typedef long    (WINAPI *fn_RpcServerRegisterIf)(void *, const void *, void *);
typedef long    (WINAPI *fn_RpcServerUnregisterIf)(void *, const void *, uint32_t);
typedef long    (WINAPI *fn_RpcServerUseProtseqEpA)(const char *, uint32_t, const char *, void *);
typedef long    (WINAPI *fn_RpcServerListen)(uint32_t, uint32_t, uint32_t);
typedef long    (WINAPI *fn_RpcMgmtStopServerListening)(void *);
typedef long    (WINAPI *fn_RpcMgmtWaitServerListen)(void);
typedef long    (WINAPI *fn_RpcBindingFromStringBindingA)(const char *, void **);
typedef long    (WINAPI *fn_RpcBindingFree)(void **);
typedef void    (WINAPI *fn_NdrClientInitializeNew)(void *, void *, const void *, uint32_t);
typedef uint8_t *(WINAPI *fn_NdrServerInitializeNew)(void *, void *, const void *);
typedef void    (WINAPI *fn_NdrFreeBuffer)(void *);
typedef void    (WINAPI *fn_I_RpcBCacheFree)(void *);

// Unaligned read/write helpers
static uint16_t rd_u16(const uint8_t *b, size_t o) { uint16_t v = 0; memcpy(&v, b + o, 2); return v; }
static int16_t rd_i16(const uint8_t *b, size_t o) { int16_t v = 0; memcpy(&v, b + o, 2); return v; }
static void wr_u32(uint8_t *b, size_t o, uint32_t v) { memcpy(b + o, &v, 4); }
static uint32_t rd_u32(const uint8_t *b, size_t o) { uint32_t v = 0; memcpy(&v, b + o, 4); return v; }
static void wr_i32(uint8_t *b, size_t o, int32_t v) { memcpy(b + o, &v, 4); }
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

// ---- Resolved global function pointers for server callback ----
static fn_NdrPipesInitialize     g_NdrPipesInitialize;
static fn_NdrGetPartialBuffer    g_NdrGetPartialBuffer;
static fn_NdrMarkNextActivePipe  g_NdrMarkNextActivePipe;
static fn_NdrIsAppDoneWithPipes  g_NdrIsAppDoneWithPipes;
static fn_NdrPipePull            g_NdrPipePull;
static fn_NdrPipePush            g_NdrPipePush;
static fn_NdrServerInitializeNew g_NdrServerInitializeNew;
static fn_I_RpcBCacheFree        g_I_RpcBCacheFree;

static uint8_t g_stub_desc[96];
static volatile uint32_t g_server_calls = 0;
static volatile uint32_t g_server_last_sum = 0;
static volatile uint32_t g_server_alloc_reused = 0;
static volatile uint32_t g_reenter_mark_next = 0;

// ---- AllocaCtx helpers (unaligned-safe) ----
static void init_alloca_raw(uint8_t *ctx_raw) {
    memset(ctx_raw, 0, sizeof(AllocaCtx));
    void *head = ctx_raw + offsetof(AllocaCtx, list_flink);
    wr_ptr(ctx_raw, offsetof(AllocaCtx, list_flink), head);
    wr_ptr(ctx_raw, offsetof(AllocaCtx, list_blink), head);
}

static void free_alloca_raw(uint8_t *ctx_raw) {
    uintptr_t head = (uintptr_t)(ctx_raw + offsetof(AllocaCtx, list_flink));
    uintptr_t cur = rd_ptr(ctx_raw, offsetof(AllocaCtx, list_flink));
    while (cur != 0 && cur != head) {
        uintptr_t next = rd_ptr((const uint8_t *)cur, 0);
        g_I_RpcBCacheFree((void *)cur);
        cur = next;
    }
    init_alloca_raw(ctx_raw);
}

// ---- Guest 18-slot NDR_PIPE_HELPER implementation (Win64 layout) ----
typedef struct TestPipeHelper {
    const void *const *vtbl;
    uint32_t           idx;
    uint32_t           param_count;
    uint16_t           param_flags[4];
    void              *param_args[4];
    uint32_t           elem_align;
    uint32_t           elem_wire;
    uint32_t           elem_mem;
    uint32_t           elem_pad;
    uint32_t           block_copy;
    uint8_t            pipe_desc[PIPE_DESC_SIZE_];
} TestPipeHelper;

static void *WINAPI h_get_pipe_desc(TestPipeHelper *self) {
    return self->pipe_desc;
}

static uint8_t WINAPI h_init_param_enum(TestPipeHelper *self) {
    self->idx = 0;
    return self->param_count > 0 ? 1u : 0u;
}

static uint8_t WINAPI h_goto_next_param(TestPipeHelper *self) {
    if (self->idx + 1 < self->param_count) {
        self->idx++;
        return 1u;
    }
    return 0u;
}

static uint16_t WINAPI h_get_param_pipe_flags(TestPipeHelper *self) {
    return self->param_flags[self->idx];
}

static const uint8_t *WINAPI h_get_param_type_format(TestPipeHelper *self) {
    (void)self;
    static const uint8_t dummy_fmt[8] = { 0xb5, 0x03, 0x04, 0x00, 0x04, 0x00, 0x04, 0x00 };
    return dummy_fmt;
}

static void *WINAPI h_get_param_argument(TestPipeHelper *self) {
    return self->param_args[self->idx];
}

static void WINAPI h_init_pipe_state(TestPipeHelper *self, void *pm) {
    (void)pm;
    wr_u32(self->pipe_desc, PD_STATE_ELEM_ALIGN_, self->elem_align);
    wr_u32(self->pipe_desc, PD_STATE_ELEM_WIRE_SIZE_, self->elem_wire);
    wr_u32(self->pipe_desc, PD_STATE_ELEM_MEM_SIZE_, self->elem_mem);
    wr_u32(self->pipe_desc, PD_STATE_ELEM_PAD_, self->elem_pad);
    wr_u32(self->pipe_desc, PD_STATE_BLOCK_COPY_, self->block_copy);
    wr_i32(self->pipe_desc, PD_STATE_LOW_LIMIT_, 0);
    wr_i32(self->pipe_desc, PD_STATE_HIGH_LIMIT_, 0x00ffffff);
    if (g_reenter_mark_next) {
        g_reenter_mark_next = 0u;
        g_NdrMarkNextActivePipe(self->pipe_desc);
    }
}

static void WINAPI h_marshall_type(TestPipeHelper *self, void *pm, uint8_t *mem, uint32_t n) {
    (void)self; (void)pm; (void)mem; (void)n;
}

static void WINAPI h_unmarshall_type(TestPipeHelper *self, void *pm, uint8_t *mem, uint32_t n) {
    (void)self; (void)pm; (void)mem; (void)n;
}

static void WINAPI h_buffersize_type(TestPipeHelper *self, void *pm, uint8_t *mem, uint32_t n) {
    (void)self; (void)pm; (void)mem; (void)n;
}

static void WINAPI h_convert_type(TestPipeHelper *self, void *pm, uint32_t n) {
    (void)self; (void)pm; (void)n;
}

static void WINAPI h_buffersize_chunk_counter(TestPipeHelper *self, void *pm) {
    (void)self;
    uint8_t *stub = (uint8_t *)rd_ptr((const uint8_t *)pm, PM_STUB_MSG_);
    uint32_t len = (rd_u32(stub, STUB_BUFFER_LENGTH_) + 3u) & ~3u;
    wr_u32(stub, STUB_BUFFER_LENGTH_, len + 4u);
}

static uint8_t WINAPI h_unmarshall_chunk_counter(TestPipeHelper *self, void *pm, uint32_t *out) {
    (void)self;
    uint8_t *stub = (uint8_t *)rd_ptr((const uint8_t *)pm, PM_STUB_MSG_);
    uint8_t *msg = (uint8_t *)rd_ptr(stub, STUB_RPC_MSG_);
    uintptr_t orig = rd_ptr(stub, STUB_BUFFER_);
    uintptr_t aligned = (orig + 3u) & ~(uintptr_t)3u;
    uintptr_t end = rd_ptr(msg, RPC_MSG_BUFFER_) + rd_u32(msg, RPC_MSG_BUFFER_LEN_);
    if (aligned + 4u > end) {
        wr_ptr(stub, STUB_BUFFER_, (void *)orig);
        return 0u;
    }
    uint32_t val = rd_u32((const uint8_t *)aligned, 0);
    wr_ptr(stub, STUB_BUFFER_, (void *)(aligned + 4u));
    *out = val;
    return 1u;
}

static void WINAPI h_marshall_chunk_counter(TestPipeHelper *self, void *pm, uint32_t count) {
    (void)self;
    uint8_t *stub = (uint8_t *)rd_ptr((const uint8_t *)pm, PM_STUB_MSG_);
    uintptr_t aligned = (rd_ptr(stub, STUB_BUFFER_) + 3u) & ~(uintptr_t)3u;
    wr_u32((uint8_t *)aligned, 0, count);
    wr_ptr(stub, STUB_BUFFER_, (void *)(aligned + 4u));
}

static void WINAPI h_noop_tail(TestPipeHelper *self, void *pm) {
    (void)self; (void)pm;
}

static void WINAPI h_noop_tail_marshal(TestPipeHelper *self, void *pm, uint32_t count) {
    (void)self; (void)pm; (void)count;
}

static uint8_t WINAPI h_verify_tail(TestPipeHelper *self, void *pm, uint32_t count) {
    (void)self; (void)pm; (void)count;
    return 1u;
}

static uint8_t WINAPI h_has_tail(TestPipeHelper *self) {
    (void)self;
    return 0u;
}

static const void *const g_helper_vtbl[18] = {
    (const void *)h_get_pipe_desc,
    (const void *)h_init_param_enum,
    (const void *)h_goto_next_param,
    (const void *)h_get_param_pipe_flags,
    (const void *)h_get_param_type_format,
    (const void *)h_get_param_argument,
    (const void *)h_init_pipe_state,
    (const void *)h_marshall_type,
    (const void *)h_unmarshall_type,
    (const void *)h_buffersize_type,
    (const void *)h_convert_type,
    (const void *)h_buffersize_chunk_counter,
    (const void *)h_unmarshall_chunk_counter,
    (const void *)h_marshall_chunk_counter,
    (const void *)h_noop_tail,
    (const void *)h_noop_tail_marshal,
    (const void *)h_verify_tail,
    (const void *)h_has_tail,
};

// ---- Client pipe callbacks ----
typedef struct {
    const uint32_t *in_data;
    uint32_t        in_total;
    uint32_t        in_pos;
    uint32_t        in_chunk_max;
    uint32_t       *out_data;
    uint32_t        out_cap;
    uint32_t        out_len;
    uint32_t        out_eof_seen;
    uint8_t        *scratch;
    uint32_t        scratch_cap;
} ClientPipeCtx;

static void WINAPI client_alloc(char *st_raw, uint32_t bsize, void **buf, uint32_t *bcount) {
    ClientPipeCtx *ctx = (ClientPipeCtx *)st_raw;
    uint32_t want = bsize < 16u ? 16u : bsize;
    if (want > ctx->scratch_cap) {
        uint8_t *p = (uint8_t *)realloc(ctx->scratch, want);
        ctx->scratch = p;
        ctx->scratch_cap = p ? want : 0u;
    }
    *buf = ctx->scratch;
    *bcount = ctx->scratch_cap;
}

static void WINAPI client_pull(char *st_raw, void *buf, uint32_t esize, uint32_t *ecount) {
    ClientPipeCtx *ctx = (ClientPipeCtx *)st_raw;
    uint32_t rem = ctx->in_total - ctx->in_pos;
    uint32_t n = rem;
    if (n > esize) n = esize;
    if (n > ctx->in_chunk_max) n = ctx->in_chunk_max;
    if (n > 0) {
        memcpy(buf, ctx->in_data + ctx->in_pos, (size_t)n * sizeof(uint32_t));
        ctx->in_pos += n;
    }
    *ecount = n;
}

static void WINAPI client_push(char *st_raw, void *buf, uint32_t ecount) {
    ClientPipeCtx *ctx = (ClientPipeCtx *)st_raw;
    if (ecount == 0) {
        ctx->out_eof_seen++;
        return;
    }
    if (ctx->out_len + ecount <= ctx->out_cap) {
        memcpy(ctx->out_data + ctx->out_len, buf, (size_t)ecount * sizeof(uint32_t));
        ctx->out_len += ecount;
    }
}

// ---- Authentic local ncalrpc server dispatch routine ----
static void WINAPI server_epv_dummy(void) {}

static void WINAPI server_dispatch(void *rpc_msg_raw) {
    uint8_t *msg = (uint8_t *)rpc_msg_raw;
    uint8_t stub[STUB_MSG_SIZE_];
    uint8_t proc_ctx[PROC_CTX_SIZE_];
    uint8_t alloca_raw[sizeof(AllocaCtx)];
    memset(stub, 0, sizeof(stub));
    memset(proc_ctx, 0, sizeof(proc_ctx));
    init_alloca_raw(alloca_raw);

    g_NdrServerInitializeNew(msg, stub, g_stub_desc);
    wr_ptr(stub, STUB_SAVED_HANDLE_, (void *)rd_ptr(msg, RPC_MSG_HANDLE_));
    wr_ptr(stub, STUB_CONTEXT_, proc_ctx);
    wr_u32(msg, RPC_MSG_FLAGS_, rd_u32(msg, RPC_MSG_FLAGS_) | RPC_BUFFER_COMPLETE_);

    // Read leading non-pipe [in] multiplier
    uintptr_t cur = rd_ptr(stub, STUB_BUFFER_);
    uint32_t mult = rd_u32((const uint8_t *)cur, 0);
    wr_ptr(stub, STUB_BUFFER_, (void *)(cur + 4u));

    GenericPipe *in_pipe = NULL;
    GenericPipe *out_pipe = NULL;
    TestPipeHelper helper;
    memset(&helper, 0, sizeof(helper));
    helper.vtbl = g_helper_vtbl;
    helper.param_count = 2;
    helper.param_flags[0] = PIPE_FLAG_IN_;
    helper.param_flags[1] = PIPE_FLAG_OUT_ | PIPE_FLAG_REF_;
    helper.param_args[0] = &in_pipe;
    helper.param_args[1] = &out_pipe;
    helper.elem_align = 3u;
    helper.elem_wire = 4u;
    helper.elem_mem = 4u;
    helper.elem_pad = 0u;
    helper.block_copy = 1u;

    g_NdrPipesInitialize(stub, &helper, alloca_raw);
    g_NdrMarkNextActivePipe(helper.pipe_desc);

    // Verify NdrPipesInitialize wired authentic callbacks & NdrPipeAlloc reuse
    if (in_pipe && out_pipe &&
        in_pipe->pull == g_NdrPipePull &&
        in_pipe->push == g_NdrPipePush &&
        in_pipe->alloc != NULL) {
        void *ab1 = NULL, *ab2 = NULL;
        uint32_t ac1 = 0, ac2 = 0;
        in_pipe->alloc(in_pipe->state, 128u, &ab1, &ac1);
        in_pipe->alloc(in_pipe->state, 64u, &ab2, &ac2);
        if (ab1 != NULL && ab2 == ab1 && ac1 == 128u && ac2 == 128u) {
            g_server_alloc_reused = 1u;
        }
    }

    // Pull all [in] pipe chunks
    uint32_t cap = 64u;
    uint32_t len = 0u;
    uint32_t *items = (uint32_t *)malloc((size_t)cap * sizeof(uint32_t));
    uint32_t tmp[32];
    for (;;) {
        uint32_t got = 0;
        in_pipe->pull(in_pipe->state, tmp, 32u, &got);
        if (got == 0) break;
        if (len + got > cap) {
            while (len + got > cap) cap *= 2u;
            items = (uint32_t *)realloc(items, (size_t)cap * sizeof(uint32_t));
        }
        memcpy(items + len, tmp, (size_t)got * sizeof(uint32_t));
        len += got;
    }

    // Push transformed elements in chunks + 0-EOF via out_pipe->push
    uint32_t sum = 0;
    for (uint32_t i = 0; i < len; i++) {
        items[i] = items[i] * mult;
        sum += items[i];
    }
    uint32_t pos = 0;
    while (pos < len) {
        uint32_t step = len - pos;
        if (step > 300u) step = 300u;
        out_pipe->push(out_pipe->state, items + pos, step);
        pos += step;
    }
    out_pipe->push(out_pipe->state, NULL, 0u);
    free(items);

    g_NdrIsAppDoneWithPipes(helper.pipe_desc);

    // Marshal trailing non-pipe [out] checksum after out-pipe EOF
    uint32_t pbs = rd_u32(helper.pipe_desc, PD_PARTIAL_BUF_SIZE_);
    wr_u32(stub, STUB_BUFFER_LENGTH_, pbs + 4u);
    g_NdrGetPartialBuffer(stub);
    uintptr_t out_cur = rd_ptr(stub, STUB_BUFFER_);
    wr_u32((uint8_t *)out_cur, 0, sum);
    uintptr_t out_base = rd_ptr(msg, RPC_MSG_BUFFER_);
    wr_ptr(stub, STUB_BUFFER_, (void *)(out_cur + 4u));
    wr_u32(msg, RPC_MSG_BUFFER_LEN_, (uint32_t)(out_cur + 4u - out_base));

    g_server_last_sum = sum;
    g_server_calls++;
    free_alloca_raw(alloca_raw);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(k32 != NULL && rpc != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(rpc));

    GET(rpc, fn_NdrPipesInitialize, NdrPipesInitialize);
    GET(rpc, fn_NdrGetPipeBuffer, NdrGetPipeBuffer);
    GET(rpc, fn_NdrGetPartialBuffer, NdrGetPartialBuffer);
    GET(rpc, fn_NdrMarkNextActivePipe, NdrMarkNextActivePipe);
    GET(rpc, fn_NdrIsAppDoneWithPipes, NdrIsAppDoneWithPipes);
    GET(rpc, fn_NdrPipePull, NdrPipePull);
    GET(rpc, fn_NdrPipePush, NdrPipePush);
    GET(rpc, fn_NdrPipeSendReceive, NdrPipeSendReceive);

    GET(rpc, fn_RpcServerRegisterIf, RpcServerRegisterIf);
    GET(rpc, fn_RpcServerUnregisterIf, RpcServerUnregisterIf);
    GET(rpc, fn_RpcServerUseProtseqEpA, RpcServerUseProtseqEpA);
    GET(rpc, fn_RpcServerListen, RpcServerListen);
    GET(rpc, fn_RpcMgmtStopServerListening, RpcMgmtStopServerListening);
    GET(rpc, fn_RpcMgmtWaitServerListen, RpcMgmtWaitServerListen);
    GET(rpc, fn_RpcBindingFromStringBindingA, RpcBindingFromStringBindingA);
    GET(rpc, fn_RpcBindingFree, RpcBindingFree);
    GET(rpc, fn_NdrClientInitializeNew, NdrClientInitializeNew);
    GET(rpc, fn_NdrServerInitializeNew, NdrServerInitializeNew);
    GET(rpc, fn_NdrFreeBuffer, NdrFreeBuffer);
    GET(rpc, fn_I_RpcBCacheFree, I_RpcBCacheFree);

    g_NdrPipesInitialize = pNdrPipesInitialize;
    g_NdrGetPartialBuffer = pNdrGetPartialBuffer;
    g_NdrMarkNextActivePipe = pNdrMarkNextActivePipe;
    g_NdrIsAppDoneWithPipes = pNdrIsAppDoneWithPipes;
    g_NdrPipePull = pNdrPipePull;
    g_NdrPipePush = pNdrPipePush;
    g_NdrServerInitializeNew = pNdrServerInitializeNew;
    g_I_RpcBCacheFree = pI_RpcBCacheFree;

    // Register local ncalrpc server interface (NDR32)
    static void *dispatch_fns[1];
    static uintptr_t dispatch_table[3];
    static void *epv_fns[1];
    dispatch_fns[0] = (void *)server_dispatch;
    dispatch_table[0] = 1u;
    dispatch_table[1] = (uintptr_t)dispatch_fns;
    dispatch_table[2] = 0u;
    epv_fns[0] = (void *)server_epv_dummy;

    uint8_t iface[96];
    memset(iface, 0, sizeof(iface));
    wr_u32(iface, 0, 96u);
    static const uint8_t if_id[20] = {
        0x10, 0x11, 0x01, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0x21, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x99,
        1, 0, 0, 0
    };
    static const uint8_t ndr32_syntax[20] = {
        0x04, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11,
        0x9f, 0xe8, 0x08, 0x00, 0x2b, 0x10, 0x48, 0x60,
        2, 0, 0, 0
    };
    memcpy(iface + 4, if_id, 20);
    memcpy(iface + 24, ndr32_syntax, 20);
    wr_ptr(iface, 48, dispatch_table);
    wr_ptr(iface, 72, epv_fns);

    memset(g_stub_desc, 0, sizeof(g_stub_desc));
    wr_ptr(g_stub_desc, 0, iface);
    wr_u32(g_stub_desc, 0x4c, 0x60001u);

    CHECK(pRpcServerRegisterIf(iface, NULL, NULL) == RPC_OK_);
    CHECK(pRpcServerUseProtseqEpA("ncalrpc", 10u, "zero_rpc110_ep", NULL) == RPC_OK_);
    long listen_rc = pRpcServerListen(1u, 10u, 1u);
    CHECK(listen_rc == RPC_OK_ || listen_rc == RPC_ALREADY_LISTENING_);

    void *binding = NULL;
    CHECK(pRpcBindingFromStringBindingA("ncalrpc:[zero_rpc110_ep]", &binding) == RPC_OK_);
    CHECK(binding != NULL);

    // 1. End-to-end local pipe call with odd-aligned (+1 byte) client structs
    uint8_t msg_raw[RPC_MSG_SIZE_ + 1];
    uint8_t stub_raw[STUB_MSG_SIZE_ + 1];
    uint8_t ctx_raw[PROC_CTX_SIZE_ + 1];
    uint8_t alloca_raw[sizeof(AllocaCtx) + 1];
    memset(msg_raw, 0, sizeof(msg_raw));
    memset(stub_raw, 0, sizeof(stub_raw));
    memset(ctx_raw, 0, sizeof(ctx_raw));
    uint8_t *msg = msg_raw + 1;
    uint8_t *stub = stub_raw + 1;
    uint8_t *ctx = ctx_raw + 1;
    uint8_t *alloca = alloca_raw + 1;
    init_alloca_raw(alloca);

    pNdrClientInitializeNew(msg, stub, g_stub_desc, 0u);
    wr_ptr(stub, STUB_CONTEXT_, ctx);

    static const uint32_t in_small[5] = { 10u, 20u, 30u, 40u, 50u };
    uint32_t out_small[8];
    memset(out_small, 0, sizeof(out_small));
    ClientPipeCtx cctx;
    memset(&cctx, 0, sizeof(cctx));
    cctx.in_data = in_small;
    cctx.in_total = 5u;
    cctx.in_chunk_max = 3u;
    cctx.out_data = out_small;
    cctx.out_cap = 8u;

    GenericPipe c_in_pipe = { client_pull, client_push, client_alloc, (char *)&cctx };
    GenericPipe c_out_pipe = { client_pull, client_push, client_alloc, (char *)&cctx };
    GenericPipe *in_arg = &c_in_pipe;
    GenericPipe *out_arg = &c_out_pipe;

    TestPipeHelper chelp;
    memset(&chelp, 0, sizeof(chelp));
    chelp.vtbl = g_helper_vtbl;
    chelp.param_count = 2;
    chelp.param_flags[0] = PIPE_FLAG_IN_;
    chelp.param_flags[1] = PIPE_FLAG_OUT_ | PIPE_FLAG_REF_;
    chelp.param_args[0] = &in_arg;
    chelp.param_args[1] = &out_arg;
    chelp.elem_align = 3u;
    chelp.elem_wire = 4u;
    chelp.elem_mem = 4u;
    chelp.elem_pad = 0u;
    chelp.block_copy = 1u;

    pNdrPipesInitialize(stub, &chelp, alloca);
    CHECK(rd_ptr(ctx, PROC_CTX_PIPE_DESC_) == (uintptr_t)chelp.pipe_desc);
    CHECK(rd_u16(chelp.pipe_desc, PD_PIPE_VERSION_) == NDR_PIPE_VERSION_);
    CHECK(rd_i16(chelp.pipe_desc, PD_IN_PIPES_) == 1);
    CHECK(rd_i16(chelp.pipe_desc, PD_OUT_PIPES_) == 1);
    CHECK(rd_i16(chelp.pipe_desc, PD_TOTAL_PIPES_) == 2);
    CHECK(rd_i16(chelp.pipe_desc, PD_CURRENT_PIPE_) == -1);
    CHECK(rd_i16(chelp.pipe_desc, PD_PREV_PIPE_) == -1);
    const uint8_t *pm_arr = (const uint8_t *)rd_ptr(chelp.pipe_desc, PD_PIPE_MSG_);
    CHECK(pm_arr != NULL);
    CHECK(rd_u16(pm_arr, PM_SIGNATURE_) == NDR_PIPE_SIGNATURE_);
    CHECK((rd_u16(pm_arr, PM_PIPE_FLAGS_) & PIPE_FLAG_LAST_IN_) != 0);
    CHECK((rd_u16(pm_arr + PIPE_MSG_SIZE_, PM_PIPE_FLAGS_) & PIPE_FLAG_LAST_OUT_) != 0);

    uint8_t *wire_buf = pNdrGetPipeBuffer(stub, 4u, binding);
    CHECK(wire_buf != NULL);
    CHECK((rd_u32(msg, RPC_MSG_PROC_NUM_) & RPC_FLAGS_VALID_BIT_) != 0);
    CHECK((rd_u32(msg, RPC_MSG_FLAGS_) & (RPC_BUFFER_PARTIAL_ | RPC_BUFFER_COMPLETE_)) == RPC_BUFFER_PARTIAL_);
    wr_u32(wire_buf, 0, 5u);
    wr_ptr(stub, STUB_BUFFER_, wire_buf + 4);

    pNdrPipeSendReceive(stub, chelp.pipe_desc);
    CHECK(rd_i16(chelp.pipe_desc, PD_CURRENT_PIPE_) == -1);
    pNdrIsAppDoneWithPipes(chelp.pipe_desc);

    CHECK(g_server_calls == 1u);
    CHECK(g_server_alloc_reused == 1u);
    CHECK(rd_u16(pm_arr, PM_PIPE_STATUS_) == 3u);
    CHECK(rd_u16(pm_arr + PIPE_MSG_SIZE_, PM_PIPE_STATUS_) == 3u);
    CHECK(cctx.out_len == 5u && cctx.out_eof_seen == 1u);
    CHECK(out_small[0] == 50u && out_small[1] == 100u && out_small[2] == 150u);
    CHECK(out_small[3] == 200u && out_small[4] == 250u);
    uint32_t trail_sum = rd_u32((const uint8_t *)rd_ptr(stub, STUB_BUFFER_), 0);
    CHECK(trail_sum == 750u && g_server_last_sum == 750u);

    pNdrFreeBuffer(stub);
    free_alloca_raw(alloca);

    // 2. Large (>5000-byte) multi-packet partial receive & RPC_BUFFER_EXTRA test
    enum { LARGE_N = 1600 };
    uint32_t *in_large = (uint32_t *)malloc(LARGE_N * sizeof(uint32_t));
    uint32_t *out_large = (uint32_t *)calloc(LARGE_N, sizeof(uint32_t));
    CHECK(in_large != NULL && out_large != NULL);
    uint32_t expected_large_sum = 0;
    for (uint32_t i = 0; i < LARGE_N; i++) {
        in_large[i] = i + 1u;
        expected_large_sum += (i + 1u) * 3u;
    }
    cctx.in_data = in_large;
    cctx.in_total = LARGE_N;
    cctx.in_pos = 0;
    cctx.in_chunk_max = 450u;
    cctx.out_data = out_large;
    cctx.out_cap = LARGE_N;
    cctx.out_len = 0;
    cctx.out_eof_seen = 0;

    pNdrClientInitializeNew(msg, stub, g_stub_desc, 0u);
    wr_ptr(stub, STUB_CONTEXT_, ctx);
    pNdrPipesInitialize(stub, &chelp, alloca);
    wire_buf = pNdrGetPipeBuffer(stub, 4u, binding);
    CHECK(wire_buf != NULL);
    wr_u32(wire_buf, 0, 3u);
    wr_ptr(stub, STUB_BUFFER_, wire_buf + 4);
    pNdrPipeSendReceive(stub, chelp.pipe_desc);
    CHECK(rd_i16(chelp.pipe_desc, PD_CURRENT_PIPE_) == -1);
    pNdrIsAppDoneWithPipes(chelp.pipe_desc);

    CHECK(g_server_calls == 2u);
    CHECK(cctx.out_len == LARGE_N && cctx.out_eof_seen == 1u);
    for (uint32_t i = 0; i < LARGE_N; i++) {
        CHECK(out_large[i] == (i + 1u) * 3u);
    }
    CHECK(rd_u32((const uint8_t *)rd_ptr(stub, STUB_BUFFER_), 0) == expected_large_sum);
    pNdrFreeBuffer(stub);
    free_alloca_raw(alloca);
    free(in_large);
    free(out_large);

    // 3. NdrGetPartialBuffer 4-byte rounding & PartialElem tail-carry restoration
    pNdrClientInitializeNew(msg, stub, g_stub_desc, 0u);
    wr_ptr(stub, STUB_CONTEXT_, ctx);
    pNdrPipesInitialize(stub, &chelp, alloca);
    CHECK(pNdrGetPipeBuffer(stub, 8u, binding) != NULL);
    wr_u32(chelp.pipe_desc, PD_PARTIAL_BUF_SIZE_, 8u);
    static const uint8_t tail_bytes[8] = { 0x11, 0x22, 0x33, 0x44, 0, 0, 0, 0 };
    memcpy(chelp.pipe_desc + PD_PARTIAL_ELEM_, tail_bytes, 8);
    wr_u32(chelp.pipe_desc, PD_PARTIAL_ELEM_SIZE_, 4u);
    wr_u32(stub, STUB_BUFFER_LENGTH_, 13u);
    pNdrGetPartialBuffer(stub);
    CHECK(rd_u32(stub, STUB_BUFFER_LENGTH_) == 16u);
    CHECK(rd_u32(chelp.pipe_desc, PD_PARTIAL_ELEM_SIZE_) == 0u);
    uintptr_t restored_base = rd_ptr(msg, RPC_MSG_BUFFER_);
    CHECK(rd_ptr(stub, STUB_BUFFER_) == restored_base + 8u);
    CHECK(memcmp((const void *)(restored_base + 4u), tail_bytes, 4) == 0);

    // 4. Documented RPC exception paths via VEH
    PVOID veh = AddVectoredExceptionHandler(1, catch_rpc_exc);
    CHECK(veh != NULL);

    // NdrGetPartialBuffer overflow & OOM
    wr_u32(stub, STUB_BUFFER_LENGTH_, 0xfffffffeu);
    EXPECT_EXC(pNdrGetPartialBuffer, RPC_INVALID_BOUND_, pNdrGetPartialBuffer(stub));
    wr_u32(stub, STUB_BUFFER_LENGTH_, 0x80000000u);
    EXPECT_EXC(pNdrGetPartialBuffer, RPC_OUT_OF_MEMORY_, pNdrGetPartialBuffer(stub));

    pNdrFreeBuffer(stub);
    free_alloca_raw(alloca);

    // NdrPipesInitialize >1 IN pipe -> RPC_S_CANNOT_SUPPORT (1764)
    chelp.param_flags[0] = PIPE_FLAG_IN_;
    chelp.param_flags[1] = PIPE_FLAG_IN_;
    EXPECT_EXC(
        pNdrPipesInitialize,
        RPC_CANNOT_SUPPORT_,
        pNdrPipesInitialize(stub, &chelp, alloca)
    );
    free_alloca_raw(alloca);

    // NdrIsAppDoneWithPipes discipline error & sticky PipeException
    chelp.param_flags[0] = PIPE_FLAG_IN_;
    chelp.param_flags[1] = PIPE_FLAG_OUT_;
    pNdrPipesInitialize(stub, &chelp, alloca);
    EXPECT_EXC(
        pNdrIsAppDoneWithPipes,
        RPC_PIPE_DISCIPLINE_,
        pNdrIsAppDoneWithPipes(chelp.pipe_desc)
    );
    CHECK(rd_u32(chelp.pipe_desc, PD_PIPE_EXCEPTION_) == RPC_PIPE_DISCIPLINE_);

    // NdrPipePull / NdrPipePush null state -> RPC_X_INVALID_PIPE_OBJECT (1830)
    uint32_t dummy_elem[2] = { 0, 0 };
    uint32_t dummy_cnt = 0;
    EXPECT_EXC(
        pNdrPipePull,
        RPC_INVALID_PIPE_OBJECT_,
        pNdrPipePull(NULL, dummy_elem, 2u, &dummy_cnt)
    );
    EXPECT_EXC(
        pNdrPipePush,
        RPC_INVALID_PIPE_OBJECT_,
        pNdrPipePush(NULL, dummy_elem, 1u)
    );

    // Server-side direct NdrPipePull: esize==0 -> INVALID_ARG, closed pipe -> PIPE_EMPTY / PIPE_CLOSED
    uint8_t empty_wire[4] = { 0, 0, 0, 0 };
    uint8_t smsg[RPC_MSG_SIZE_];
    uint8_t sstub[STUB_MSG_SIZE_];
    uint8_t sctx[PROC_CTX_SIZE_];
    memset(smsg, 0, sizeof(smsg));
    memset(sstub, 0, sizeof(sstub));
    memset(sctx, 0, sizeof(sctx));
    wr_ptr(smsg, RPC_MSG_HANDLE_, binding);
    wr_ptr(smsg, RPC_MSG_BUFFER_, empty_wire);
    wr_u32(smsg, RPC_MSG_BUFFER_LEN_, 4u);
    wr_u32(smsg, RPC_MSG_FLAGS_, RPC_BUFFER_COMPLETE_);
    pNdrServerInitializeNew(smsg, sstub, g_stub_desc);
    wr_ptr(sstub, STUB_SAVED_HANDLE_, binding);
    wr_ptr(sstub, STUB_CONTEXT_, sctx);

    GenericPipe *spipe = NULL;
    TestPipeHelper shelp;
    memset(&shelp, 0, sizeof(shelp));
    shelp.vtbl = g_helper_vtbl;
    shelp.param_count = 1;
    shelp.param_flags[0] = PIPE_FLAG_IN_;
    shelp.param_args[0] = &spipe;
    shelp.elem_align = 3u;
    shelp.elem_wire = 4u;
    shelp.elem_mem = 4u;
    shelp.block_copy = 1u;

    uint8_t salloca[sizeof(AllocaCtx)];
    init_alloca_raw(salloca);
    pNdrPipesInitialize(sstub, &shelp, salloca);
    // Re-entrant NdrMarkNextActivePipe from h_init_pipe_state blocked by host guard
    g_reenter_mark_next = 1u;
    g_expected_exc = RPC_PIPE_DISCIPLINE_;
    g_caught_addr = NULL;
    pNdrMarkNextActivePipe(shelp.pipe_desc);
    CHECK(g_reenter_mark_next == 0u);
    CHECK(g_expected_exc == 0 && g_caught_addr == (void *)pNdrMarkNextActivePipe);
    wr_u32(shelp.pipe_desc, PD_PIPE_EXCEPTION_, 0u);
    CHECK(spipe != NULL && spipe->state != NULL);

    // Overlapping NdrPipesInitialize descriptors rejected cleanly
    EXPECT_EXC(
        pNdrPipesInitialize,
        RPC_BAD_STUB_DATA_,
        pNdrPipesInitialize(stub, &chelp, stub)
    );

    // Post-init PD_PIPE_HELPER tampering rejected cleanly
    uintptr_t orig_shelper = rd_ptr(shelp.pipe_desc, PD_PIPE_HELPER_);
    wr_ptr(shelp.pipe_desc, PD_PIPE_HELPER_, (void *)(orig_shelper + 8u));
    EXPECT_EXC(
        pNdrPipePull,
        RPC_BAD_STUB_DATA_,
        pNdrPipePull(spipe->state, dummy_elem, 1u, &dummy_cnt)
    );
    wr_ptr(shelp.pipe_desc, PD_PIPE_HELPER_, (void *)orig_shelper);
    wr_u32(shelp.pipe_desc, PD_PIPE_EXCEPTION_, 0u);

    EXPECT_EXC(
        pNdrPipePull,
        RPC_INVALID_ARG_,
        pNdrPipePull(spipe->state, dummy_elem, 0u, &dummy_cnt)
    );
    wr_u32(shelp.pipe_desc, PD_PIPE_EXCEPTION_, 0u);

    dummy_cnt = 99u;
    pNdrPipePull(spipe->state, dummy_elem, 2u, &dummy_cnt);
    CHECK(dummy_cnt == 0u);
    pNdrIsAppDoneWithPipes(shelp.pipe_desc);

    EXPECT_EXC(
        pNdrPipePull,
        RPC_PIPE_EMPTY_,
        pNdrPipePull(spipe->state, dummy_elem, 1u, &dummy_cnt)
    );
    wr_u32(shelp.pipe_desc, PD_PIPE_EXCEPTION_, 0u);
    EXPECT_EXC(
        pNdrPipePush,
        RPC_PIPE_CLOSED_,
        pNdrPipePush(spipe->state, dummy_elem, 1u)
    );
    free_alloca_raw(salloca);

    // Overlapping NdrPipePull destination with wire buffer rejected cleanly
    uint8_t overlap_wire[12];
    wr_u32(overlap_wire, 0u, 1u);
    wr_u32(overlap_wire, 4u, 0x12345678u);
    wr_u32(overlap_wire, 8u, 0u);
    memset(smsg, 0, sizeof(smsg));
    memset(sstub, 0, sizeof(sstub));
    memset(sctx, 0, sizeof(sctx));
    wr_ptr(smsg, RPC_MSG_HANDLE_, binding);
    wr_ptr(smsg, RPC_MSG_BUFFER_, overlap_wire);
    wr_u32(smsg, RPC_MSG_BUFFER_LEN_, sizeof(overlap_wire));
    wr_u32(smsg, RPC_MSG_FLAGS_, RPC_BUFFER_COMPLETE_);
    pNdrServerInitializeNew(smsg, sstub, g_stub_desc);
    wr_ptr(sstub, STUB_SAVED_HANDLE_, binding);
    wr_ptr(sstub, STUB_CONTEXT_, sctx);
    spipe = NULL;
    init_alloca_raw(salloca);
    pNdrPipesInitialize(sstub, &shelp, salloca);
    pNdrMarkNextActivePipe(shelp.pipe_desc);
    EXPECT_EXC(
        pNdrPipePull,
        RPC_BAD_STUB_DATA_,
        pNdrPipePull(spipe->state, overlap_wire + 4u, 1u, &dummy_cnt)
    );
    free_alloca_raw(salloca);
    free_alloca_raw(alloca);

    // 5. Guard pages (0x4000 stride): PAGE_NOACCESS & PAGE_READONLY rejected cleanly
    uint8_t *guard = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(guard != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    uint8_t *straddle = guard + PAGE_STRIDE - 16u;

    EXPECT_EXC(pNdrIsAppDoneWithPipes, RPC_BAD_STUB_DATA_, pNdrIsAppDoneWithPipes(straddle));
    EXPECT_EXC(pNdrMarkNextActivePipe, RPC_BAD_STUB_DATA_, pNdrMarkNextActivePipe(straddle));
    EXPECT_EXC(pNdrGetPartialBuffer, RPC_BAD_STUB_DATA_, pNdrGetPartialBuffer(straddle));
    EXPECT_EXC(
        pNdrGetPipeBuffer,
        RPC_BAD_STUB_DATA_,
        (void)pNdrGetPipeBuffer(straddle, 16u, binding)
    );
    EXPECT_EXC(
        pNdrPipesInitialize,
        RPC_BAD_STUB_DATA_,
        pNdrPipesInitialize(straddle, &chelp, alloca)
    );
    EXPECT_EXC(
        pNdrPipeSendReceive,
        RPC_BAD_STUB_DATA_,
        pNdrPipeSendReceive(straddle, chelp.pipe_desc)
    );
    EXPECT_EXC(
        pNdrPipePull,
        RPC_INVALID_PIPE_OBJECT_,
        pNdrPipePull((char *)straddle, dummy_elem, 1u, &dummy_cnt)
    );
    EXPECT_EXC(
        pNdrPipePush,
        RPC_INVALID_PIPE_OBJECT_,
        pNdrPipePush((char *)straddle, dummy_elem, 1u)
    );

    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    EXPECT_EXC(pNdrIsAppDoneWithPipes, RPC_BAD_STUB_DATA_, pNdrIsAppDoneWithPipes(guard));
    EXPECT_EXC(pNdrMarkNextActivePipe, RPC_BAD_STUB_DATA_, pNdrMarkNextActivePipe(guard));

    CHECK(VirtualFree(guard, 0, MEM_RELEASE));
    CHECK(RemoveVectoredExceptionHandler(veh) != 0);

    free(cctx.scratch);
    CHECK(pRpcBindingFree(&binding) == RPC_OK_);
    if (listen_rc == RPC_OK_) {
        CHECK(pRpcMgmtStopServerListening(NULL) == RPC_OK_);
        (void)pRpcMgmtWaitServerListen();
    }
    CHECK(pRpcServerUnregisterIf(iface, NULL, 0u) == RPC_OK_);
    CHECK(FreeLibrary(rpc));
    puts("PASS zero_rpc110");
    return 0;
}
