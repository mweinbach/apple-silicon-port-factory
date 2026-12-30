// Extended local Win64 NDR32 Oi2 sequence tests:
// 1. Async NDR sequence parameters (NdrAsyncClientCall / Ndr64AsyncClientCall / NdrAsyncServerCall)
// 2. Nullable top-level FC_UP and FC_FP pointers (null, aliasing, indirect FC_RP(FC_POINTER_DEREF))
// 3. [out] / [in, out] strings (FC_STRING_SIZED, fixed FC_CSTRING/FC_WSTRING, indirect char**/WCHAR**)
// 4. Non-zero varying array offsets (server receive, client reply, bounds checks)
// 5. Non-local data representation (NDR_BIG_ENDIAN on read-only input, unsupported drep errors)
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <rpcasync.h>
#include <stdalign.h>

static RPC_SERVER_INTERFACE iface = {
    .Length = sizeof(RPC_SERVER_INTERFACE),
    .InterfaceId = {{0x9a41c802, 0x3f1b, 0x4d72, {0x8e, 0x19, 0x55, 0x61, 0x20, 0xab, 0x7c, 0x03}}, {1, 0}},
    .TransferSyntax = {{0x8a885d04, 0x1ceb, 0x11c9, {0x9f, 0xe8, 8, 0, 0x2b, 0x10, 0x48, 0x60}}, {2, 0}},
};

#define PROC_OI(oi, op, boff, flags, nparams, stack_bytes)                                     \
    0, (oi), 0, 0, 0, 0, (op), 0, (stack_bytes), 0, 0x32, 0, (boff), 0, 0, 0, 0, 0, (flags),   \
        (nparams), 10, 1, 0, 0, 0, 0, 0, 0, 0, 0
#define RESULT_AT(off) 0x70, 0, (off), 0, 8, 0

static const unsigned char format[] = {
    // 0 (off 0, 60B): LONG op_up_fp(h, in ULONG n, in unique LONG *u, in/out ptr LONG *a, in/out ptr LONG *b)
    PROC_OI(0x49, 0, 0, 0x47, 5, 48),
    0x48, 0x00, 8, 0, 9, 0,
    0x0b, 0x00, 16, 0, 30, 0,
    0x1b, 0x00, 24, 0, 34, 0,
    0x1b, 0x00, 32, 0, 34, 0,
    RESULT_AT(40),
    // 1 (off 60, 66B): LONG op_strings(h, in ULONG n, in/out sized char *sa, out sized WCHAR *sw, out char fx[12], out WCHAR fw[8])
    PROC_OI(0x48, 1, 0, 0x47, 6, 56),
    0x48, 0x00, 8, 0, 9, 0,
    0x1b, 0x01, 16, 0, 54, 0,
    0x13, 0x01, 24, 0, 62, 0,
    0x13, 0x00, 32, 0, 70, 0,
    0x13, 0x00, 40, 0, 74, 0,
    RESULT_AT(48),
    // 2 (off 126, 60B): LONG op_indirect(h, in ULONG mode, out char **s_out, in/out ptr WCHAR **w1, out ptr WCHAR **w2)
    PROC_OI(0x49, 2, 0, 0x47, 5, 48),
    0x48, 0x00, 8, 0, 9, 0,
    0x13, 0x20, 16, 0, 38, 0,
    0x1b, 0x20, 24, 0, 46, 0,
    0x13, 0x20, 32, 0, 46, 0,
    RESULT_AT(40),
    // 3 (off 186, 54B): LONG op_grow_arr(h, in/out ULONG *n, in/out size_is(,*n) LONG **pp, out dontfree char **df)
    PROC_OI(0x48, 3, 0, 0x47, 4, 40),
    0x58, 0x01, 8, 0, 9, 0,
    0x1b, 0x20, 16, 0, 106, 0,
    0x13, 0x20, 24, 0, 142, 0,
    RESULT_AT(32),
    // 4 (off 240, 54B): LONG op_cvar_off(h, in/out LONG *arr, in ULONG cap, in/out ULONG *used)
    PROC_OI(0x48, 4, 0, 0x47, 4, 40),
    0x1b, 0x01, 8, 0, 12, 0,
    0x48, 0x00, 16, 0, 9, 0,
    0x58, 0x01, 24, 0, 9, 0,
    RESULT_AT(32),
    // 5 (off 294, 54B): LONG op_be_mix(h, in ULONG n, in unique INT64 *hp, in unique WCHAR *ws)
    PROC_OI(0x48, 5, 0, 0x46, 4, 40),
    0x48, 0x00, 8, 0, 9, 0,
    0x0b, 0x00, 16, 0, 90, 0,
    0x0b, 0x00, 24, 0, 114, 0,
    RESULT_AT(32),
    // 6 (off 348, 60B): async LONG op_async(as, h, in ULONG n, in/out LONG *arr, out sized char *msg, out char **alloc_s)
    PROC_OI(0x48, 6, 8, 0xc7, 5, 56),
    0x48, 0x04, 16, 0, 9, 0,
    0x1b, 0x05, 24, 0, 118, 0,
    0x13, 0x01, 32, 0, 130, 0,
    0x13, 0x20, 40, 0, 38, 0,
    RESULT_AT(48),
    // 7 (off 408, 54B): LONG op_cvar_reply(h, in/out BYTE *arr, in ULONG cap, in/out ULONG *used)
    PROC_OI(0x48, 7, 0, 0x47, 4, 40),
    0x1b, 0x01, 8, 0, 146, 0,
    0x48, 0x00, 16, 0, 9, 0,
    0x58, 0x01, 24, 0, 9, 0,
    RESULT_AT(32),
};
static const unsigned short offsets[] = {0, 60, 126, 186, 240, 294, 348, 408};

static const unsigned char types[] = {
    // 0 (12B): FC_CARRAY LONG, size_is(slot 8)
    0x1b, 3, 4, 0, 0x29, 0, 8, 0, 0, 0, 0x08, 0x5b,
    // 12 (18B): FC_CVARRAY LONG, size_is(slot 16), length_is(*slot 24)
    0x1c, 3, 4, 0, 0x29, 0, 16, 0, 0, 0, 0x29, 0x54, 24, 0, 0, 0, 0x08, 0x5b,
    // 30 (4B): FC_UP -> 0
    0x12, 0x00, 0xe0, 0xff,
    // 34 (4B): FC_FP -> 0
    0x14, 0x00, 0xdc, 0xff,
    // 38 (4B): FC_RP(DEREF|ALLOCED_ON_STACK) -> 42
    0x11, 0x14, 2, 0,
    // 42 (4B): FC_UP(SIMPLE_POINTER) FC_C_CSTRING
    0x12, 0x08, 0x22, 0x5c,
    // 46 (4B): FC_RP(DEREF|ALLOCED_ON_STACK) -> 50
    0x11, 0x14, 2, 0,
    // 50 (4B): FC_FP(SIMPLE_POINTER) FC_C_WSTRING
    0x14, 0x08, 0x25, 0x5c,
    // 54 (8B): FC_C_CSTRING, FC_STRING_SIZED, size_is(slot 8)
    0x22, 0x44, 0x29, 0, 8, 0, 0, 0,
    // 62 (8B): FC_C_WSTRING, FC_STRING_SIZED, size_is(slot 8)
    0x25, 0x44, 0x29, 0, 8, 0, 0, 0,
    // 70 (4B): FC_CSTRING, FC_PAD, 12
    0x26, 0x5c, 12, 0,
    // 74 (4B): FC_WSTRING, FC_PAD, 8
    0x29, 0x5c, 8, 0,
    // 78 (12B): FC_CARRAY FC_HYPER, size_is(slot 8)
    0x1b, 7, 8, 0, 0x29, 0, 8, 0, 0, 0, 0x0b, 0x5b,
    // 90 (4B): FC_UP -> 78
    0x12, 0x00, 0xf2, 0xff,
    // 94 (12B): FC_CARRAY LONG, size_is(*slot 8)
    0x1b, 3, 4, 0, 0x29, 0x54, 8, 0, 0, 0, 0x08, 0x5b,
    // 106 (4B): FC_RP(DEREF|ALLOCED_ON_STACK) -> 110
    0x11, 0x14, 2, 0,
    // 110 (4B): FC_UP -> 94
    0x12, 0x00, 0xee, 0xff,
    // 114 (4B): FC_UP(SIMPLE_POINTER) FC_C_WSTRING
    0x12, 0x08, 0x25, 0x5c,
    // 118 (12B): FC_CARRAY LONG, size_is(slot 16)
    0x1b, 3, 4, 0, 0x29, 0, 16, 0, 0, 0, 0x08, 0x5b,
    // 130 (8B): FC_C_CSTRING, FC_STRING_SIZED, size_is(slot 16)
    0x22, 0x44, 0x29, 0, 16, 0, 0, 0,
    // 138 (4B): FC_UP(DONT_FREE|SIMPLE_POINTER) FC_C_CSTRING
    0x12, 0x0a, 0x22, 0x5c,
    // 142 (4B): FC_RP(DEREF|ALLOCED_ON_STACK) -> 138
    0x11, 0x14, 0xfa, 0xff,
    // 146 (18B): FC_CVARRAY BYTE, size_is(slot 16), length_is(*slot 24)
    0x1c, 0, 1, 0, 0x29, 0, 16, 0, 0, 0, 0x29, 0x54, 24, 0, 0, 0, 0x01, 0x5b,
    // 164 (2B): unsized FC_C_CSTRING
    0x22, 0x5c,
};

// Standalone malformed format with unsized direct [out] conformant string.
static const unsigned char bad_out_str_fmt[] = {
    PROC_OI(0x48, 0, 0, 0x45, 2, 24),
    0x13, 0x01, 8, 0, 164, 0,
    RESULT_AT(16),
};

static volatile LONG alloc_calls, free_calls, srv_failed, srv_calls;

static void *__RPC_USER tracked_alloc(size_t n) {
    InterlockedIncrement(&alloc_calls);
    return HeapAlloc(GetProcessHeap(), 0, n ? n : 1);
}

static void __RPC_USER tracked_free(void *p) {
    if (!p) return;
    InterlockedIncrement(&free_calls);
    HeapFree(GetProcessHeap(), 0, p);
}

static MIDL_STUB_DESC stub = {
    .RpcInterfaceInformation = &iface,
    .pfnAllocate = tracked_alloc,
    .pfnFree = tracked_free,
    .pFormatTypes = types,
    .Version = 0x50002,
};

static __typeof__(&RpcAsyncInitializeHandle) pRpcAsyncInitializeHandle;
static __typeof__(&RpcAsyncCompleteCall) pRpcAsyncCompleteCall;
static __typeof__(&RpcAsyncAbortCall) pRpcAsyncAbortCall;
static __typeof__(&RpcAsyncGetCallStatus) pRpcAsyncGetCallStatus;
static __typeof__(&NdrAsyncClientCall) pNdrAsyncClientCall;
static __typeof__(&Ndr64AsyncClientCall) pNdr64AsyncClientCall;
static __typeof__(&NdrAsyncServerCall) pNdrAsyncServerCall;

static LONG WINAPI op_up_fp(handle_t h, ULONG n, const LONG *u, LONG *a, LONG *b) {
    InterlockedIncrement(&srv_calls);
    if (!h) { InterlockedIncrement(&srv_failed); return -1; }
    LONG sum = 0;
    if (u) {
        for (ULONG i = 0; i < n; ++i) sum += u[i];
    } else {
        sum += 1000;
    }
    if (a && b && a == b) {
        for (ULONG i = 0; i < n; ++i) a[i] += 10;
        return sum + 1;
    }
    if (a) {
        for (ULONG i = 0; i < n; ++i) a[i] += 100;
    }
    if (b) {
        for (ULONG i = 0; i < n; ++i) b[i] += 200;
    }
    return sum + (a ? 2 : 0) + (b ? 4 : 0);
}

static LONG WINAPI op_strings(handle_t h, ULONG n, char *sa, WCHAR *sw, char *fx, WCHAR *fw) {
    InterlockedIncrement(&srv_calls);
    if (!h || !sa || !sw || !fx || !fw || n != 16 || strcmp(sa, "hi") != 0) {
        InterlockedIncrement(&srv_failed);
        return -1;
    }
    memcpy(sa, "expanded", 9);
    const WCHAR wout[] = L"\u03a9-ok";
    memcpy(sw, wout, sizeof(wout));
    memcpy(fx, "fixed-a", 8);
    const WCHAR fwout[] = L"fw!";
    memcpy(fw, fwout, sizeof(fwout));
    return 42;
}

static LONG WINAPI op_indirect(handle_t h, ULONG mode, char **s_out, WCHAR **w1, WCHAR **w2) {
    InterlockedIncrement(&srv_calls);
    if (!h || !s_out || !w1 || !w2 || *s_out != NULL || *w2 != NULL) {
        InterlockedIncrement(&srv_failed);
        return -1;
    }
    if (mode == 0) {
        // Return NULL for s_out and alias *w1 == *w2 to a freshly allocated wide string.
        if (*w1 == NULL || wcscmp(*w1, L"in") != 0) { InterlockedIncrement(&srv_failed); return -2; }
        WCHAR *shared = (WCHAR *)tracked_alloc(sizeof(L"shared-fp"));
        memcpy(shared, L"shared-fp", sizeof(L"shared-fp"));
        *s_out = NULL;
        *w1 = shared;
        *w2 = shared;
        return 11;
    }
    if (mode == 1) {
        // In-place modify *w1 (same isolated allocation, must NOT call tracked_free), clear *w1 when *w1 was NULL.
        if (*w1 != NULL) { InterlockedIncrement(&srv_failed); return -3; }
        char *s = (char *)tracked_alloc(6);
        memcpy(s, "alloc", 6);
        *s_out = s;
        *w1 = NULL;
        *w2 = NULL;
        return 22;
    }
    // mode == 2: edit *w1 in place ("ab" -> "xy") and return s_out.
    if (!*w1 || wcscmp(*w1, L"ab") != 0) { InterlockedIncrement(&srv_failed); return -4; }
    (*w1)[0] = L'x';
    (*w1)[1] = L'y';
    *s_out = NULL;
    *w2 = NULL;
    return 33;
}

static char static_dontfree[] = "static-literal";

static LONG WINAPI op_grow_arr(handle_t h, ULONG *n, LONG **pp, char **df) {
    InterlockedIncrement(&srv_calls);
    if (!h || !n || !pp || !df || *n != 2 || !*pp || (*pp)[0] != 7 || (*pp)[1] != 9) {
        InterlockedIncrement(&srv_failed);
        return -1;
    }
    LONG *grown = (LONG *)tracked_alloc(5 * sizeof(LONG));
    for (LONG i = 0; i < 5; ++i) grown[i] = (i + 1) * 11;
    *n = 5;
    *pp = grown;
    *df = static_dontfree; // FC_DONT_FREE: server must NOT call tracked_free.
    return 55;
}

static LONG WINAPI op_cvar_off(handle_t h, LONG *arr, ULONG cap, ULONG *used) {
    InterlockedIncrement(&srv_calls);
    if (!h || !arr || !used || cap != 6 || *used != 3) {
        InterlockedIncrement(&srv_failed);
        return -1;
    }
    // Expect offset=2: [0, 0, 10, 20, 30, 0].
    if (arr[0] != 0 || arr[1] != 0 || arr[2] != 10 || arr[3] != 20 || arr[4] != 30 || arr[5] != 0) {
        InterlockedIncrement(&srv_failed);
        return -2;
    }
    LONG total = arr[2] + arr[3] + arr[4];
    arr[0] = total;
    arr[1] = -total;
    *used = 2;
    return 66;
}

static LONG WINAPI op_be_mix(handle_t h, ULONG n, const INT64 *hp, const WCHAR *ws) {
    InterlockedIncrement(&srv_calls);
    if (!h) { InterlockedIncrement(&srv_failed); return -1; }
    if (n == 0) {
        if (hp != NULL || ws != NULL) { InterlockedIncrement(&srv_failed); return -2; }
        return 70;
    }
    if (n != 2 || !hp || !ws) { InterlockedIncrement(&srv_failed); return -3; }
    if (hp[0] != 0x0102030405060708LL || hp[1] != (INT64)0x1122334455667788ULL) {
        InterlockedIncrement(&srv_failed);
        return -4;
    }
    if (wcscmp(ws, L"\u03a9!") != 0) { InterlockedIncrement(&srv_failed); return -5; }
    return 71;
}

static void WINAPI op_async(PRPC_ASYNC_STATE as, handle_t h, ULONG n, LONG *arr, char *msg, char **alloc_s) {
    InterlockedIncrement(&srv_calls);
    if (!as || !h || !arr || !msg || !alloc_s || *alloc_s != NULL) {
        InterlockedIncrement(&srv_failed);
        pRpcAsyncAbortCall(as, RPC_S_INTERNAL_ERROR);
        return;
    }
    if (n == 99) {
        pRpcAsyncAbortCall(as, RPC_S_ACCESS_DENIED);
        return;
    }
    for (ULONG i = 0; i < n; ++i) arr[i] *= 3;
    snprintf(msg, n, "n=%lu", (unsigned long)n);
    char *s = (char *)tracked_alloc(6);
    memcpy(s, "async", 6);
    *alloc_s = s;
    LONG result = (LONG)(n + 100);
    if (pRpcAsyncCompleteCall(as, &result) != RPC_S_OK) InterlockedIncrement(&srv_failed);
}

static LONG WINAPI op_cvar_reply_unused(handle_t h, BYTE *arr, ULONG cap, ULONG *used) {
    (void)h; (void)arr; (void)cap; (void)used;
    InterlockedIncrement(&srv_failed);
    return -1;
}

// Custom raw RPC dispatch for op 7 returning non-zero varying array offsets on the wire.
static void __RPC_USER custom_cvar_dispatch(PRPC_MESSAGE msg) {
    if (!msg || !msg->Buffer || msg->BufferLength < 20) RpcRaiseException(RPC_X_BAD_STUB_DATA);
    const ULONG *in = (const ULONG *)msg->Buffer;
    ULONG actual = in[2];
    ULONG cap_idx = 3 + ((actual + 3) / 4);
    if (actual > 64 || msg->BufferLength < (cap_idx + 2) * sizeof(ULONG)) RpcRaiseException(RPC_X_BAD_STUB_DATA);
    ULONG cap = in[cap_idx];
    msg->DataRepresentation = NDR_LOCAL_DATA_REPRESENTATION;
    msg->BufferLength = (cap == 9) ? 20 : 24;
    if (I_RpcGetBuffer(msg) != RPC_S_OK) RpcRaiseException(RPC_S_OUT_OF_MEMORY);
    ULONG *out = (ULONG *)msg->Buffer;
    if (cap == 6) {
        // max=6, offset=2, actual=2, bytes 'Z','Y', used=2, ret=77
        out[0] = 6; out[1] = 2; out[2] = 2;
        out[3] = (ULONG)'Z' | ((ULONG)'Y' << 8);
        out[4] = 2; out[5] = 77;
    } else if (cap == 7) {
        // Invalid: offset=5 + actual=2 > max=6
        out[0] = 6; out[1] = 5; out[2] = 2;
        out[3] = 0x4142;
        out[4] = 2; out[5] = 77;
    } else {
        // Empty slice at offset=2: max=9, offset=2, actual=0, used=0, ret=88
        out[0] = 9; out[1] = 2; out[2] = 0;
        out[3] = 0; out[4] = 88;
    }
}

static DWORD call_srv_expect(PRPC_MESSAGE msg, int use_all) {
    DWORD code = 0;
    __try {
        if (use_all) NdrServerCallAll(msg);
        else NdrServerCall2(msg);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        code = GetExceptionCode();
    }
    return code;
}

static void wr_be32(unsigned char *p, ULONG v) {
    p[0] = (unsigned char)(v >> 24);
    p[1] = (unsigned char)(v >> 16);
    p[2] = (unsigned char)(v >> 8);
    p[3] = (unsigned char)v;
}

static void wr_be64(unsigned char *p, ULONGLONG v) {
    wr_be32(p, (ULONG)(v >> 32));
    wr_be32(p + 4, (ULONG)v);
}

static int test_direct_wire_and_endian(RPC_BINDING_HANDLE h) {
    RPC_MESSAGE msg = {
        .Handle = h,
        .DataRepresentation = NDR_LOCAL_DATA_REPRESENTATION,
        .TransferSyntax = &iface.TransferSyntax,
        .RpcInterfaceInformation = &iface,
    };

    // 1. Little-endian FC_CVARRAY with offset=2, actual=3, max=6 (op 4).
    alignas(8) ULONG cvar_le[] = {6, 2, 3, 10, 20, 30, 6, 3};
    msg.ProcNum = 4;
    msg.Buffer = cvar_le;
    msg.BufferLength = sizeof(cvar_le);
    NdrServerCall2(&msg);
    CHECK(msg.DataRepresentation == NDR_LOCAL_DATA_REPRESENTATION);
    CHECK(msg.BufferLength == 28);
    ULONG *rep = (ULONG *)msg.Buffer;
    CHECK(rep[0] == 6 && rep[1] == 0 && rep[2] == 2 && rep[3] == 60 && rep[4] == (ULONG)-60 && rep[5] == 2 && rep[6] == 66);
    CHECK(!I_RpcFreeBuffer(&msg));

    // 2. Non-zero offset on string (op 5, FC_UP WCHAR*) must be rejected.
    alignas(8) ULONG bad_str_off[] = {
        0,          // n=0
        0,          // hp=NULL
        0x20000,    // ws ref_id
        2, 1, 1,    // max=2, offset=1, actual=1 (illegal for string)
        0,          // "\0"
    };
    msg.ProcNum = 5;
    msg.Buffer = bad_str_off;
    msg.BufferLength = sizeof(bad_str_off);
    CHECK(call_srv_expect(&msg, 0) == RPC_X_BAD_STUB_DATA);

    // 3. Unsized FC_C_WSTRING with max != actual must be rejected.
    alignas(8) ULONG bad_str_max[] = {0, 0, 0x20000, 4, 0, 1, 0};
    msg.Buffer = bad_str_max;
    msg.BufferLength = sizeof(bad_str_max);
    CHECK(call_srv_expect(&msg, 0) == RPC_X_BAD_STUB_DATA);

    // 4. Big-endian FC_CVARRAY with offset=2 (op 4) on PAGE_READONLY input buffer.
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    unsigned char *ro = (unsigned char *)VirtualAlloc(NULL, si.dwPageSize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(ro != NULL);
    unsigned char cvar_be[32];
    wr_be32(cvar_be + 0, 6); wr_be32(cvar_be + 4, 2); wr_be32(cvar_be + 8, 3);
    wr_be32(cvar_be + 12, 10); wr_be32(cvar_be + 16, 20); wr_be32(cvar_be + 20, 30);
    wr_be32(cvar_be + 24, 6); wr_be32(cvar_be + 28, 3);
    memcpy(ro, cvar_be, sizeof(cvar_be));
    DWORD oldp = 0;
    CHECK(VirtualProtect(ro, si.dwPageSize, PAGE_READONLY, &oldp));
    msg.ProcNum = 4;
    msg.DataRepresentation = 0x00000000u; // NDR_BIG_ENDIAN (BE int, ASCII, IEEE float)
    msg.Buffer = ro;
    msg.BufferLength = sizeof(cvar_be);
    NdrServerCallAll(&msg);
    CHECK(msg.DataRepresentation == NDR_LOCAL_DATA_REPRESENTATION);
    CHECK(!memcmp(ro, cvar_be, sizeof(cvar_be))); // Caller's BE buffer was NOT mutated.
    rep = (ULONG *)msg.Buffer;
    CHECK(msg.BufferLength == 28 && rep[3] == 60 && rep[6] == 66);
    CHECK(!I_RpcFreeBuffer(&msg));

    // 5. Big-endian FC_UP FC_HYPER + FC_UP FC_C_WSTRING (op 5) on PAGE_READONLY buffer.
    // Layout: n=2 (0..4), hp ref_id=0x20000 (4..8), max=2 (8..12), pad (12..16),
    //         hp[0] (16..24), hp[1] (24..32), ws ref_id=0x20004 (32..36),
    //         max=3 (36..40), off=0 (40..44), act=3 (44..48), U+03A9 '!' '\0' (48..54).
    CHECK(VirtualProtect(ro, si.dwPageSize, PAGE_READWRITE, &oldp));
    unsigned char mix_be[56] = {0};
    wr_be32(mix_be + 0, 2);
    wr_be32(mix_be + 4, 0x20000);
    wr_be32(mix_be + 8, 2);
    wr_be64(mix_be + 16, 0x0102030405060708ULL);
    wr_be64(mix_be + 24, 0x1122334455667788ULL);
    wr_be32(mix_be + 32, 0x20004);
    wr_be32(mix_be + 36, 3);
    wr_be32(mix_be + 40, 0);
    wr_be32(mix_be + 44, 3);
    mix_be[48] = 0x03; mix_be[49] = 0xa9;
    mix_be[50] = 0x00; mix_be[51] = '!';
    mix_be[52] = 0x00; mix_be[53] = 0x00;
    memcpy(ro, mix_be, sizeof(mix_be));
    // Also place aliased BE FC_FP request (op 0) at ro + 128:
    // n=2 (0..4), u=NULL (4..8), a ref_id=1 (8..12), max=2 (12..16), [5, 6] (16..24), b ref_id=1 (24..28).
    unsigned char fp_be[28];
    wr_be32(fp_be + 0, 2);
    wr_be32(fp_be + 4, 0);
    wr_be32(fp_be + 8, 1);
    wr_be32(fp_be + 12, 2);
    wr_be32(fp_be + 16, 5);
    wr_be32(fp_be + 20, 6);
    wr_be32(fp_be + 24, 1);
    memcpy(ro + 128, fp_be, sizeof(fp_be));
    CHECK(VirtualProtect(ro, si.dwPageSize, PAGE_READONLY, &oldp));

    msg.ProcNum = 5;
    msg.DataRepresentation = 0u;
    msg.Buffer = ro;
    msg.BufferLength = 54;
    NdrServerCall2(&msg);
    CHECK(msg.DataRepresentation == NDR_LOCAL_DATA_REPRESENTATION);
    CHECK(msg.BufferLength == 4 && *(ULONG *)msg.Buffer == 71);
    CHECK(!memcmp(ro, mix_be, 54));
    CHECK(!I_RpcFreeBuffer(&msg));

    // Null FC_UP pair in big-endian: n=0, hp=0, ws=0.
    alignas(8) unsigned char null_be[12] = {0};
    msg.DataRepresentation = 0u;
    msg.Buffer = null_be;
    msg.BufferLength = 12;
    NdrServerCall2(&msg);
    CHECK(msg.DataRepresentation == NDR_LOCAL_DATA_REPRESENTATION && *(ULONG *)msg.Buffer == 70);
    CHECK(!I_RpcFreeBuffer(&msg));

    // Aliased FC_FP in big-endian: reply emits ref_id=1, max=2, [15, 16], ref_id=1 (deduplicated!), ret=1001.
    msg.ProcNum = 0;
    msg.DataRepresentation = 0u;
    msg.Buffer = ro + 128;
    msg.BufferLength = sizeof(fp_be);
    NdrServerCall2(&msg);
    CHECK(msg.DataRepresentation == NDR_LOCAL_DATA_REPRESENTATION);
    CHECK(msg.BufferLength == 24);
    rep = (ULONG *)msg.Buffer;
    CHECK(rep[0] == 1 && rep[1] == 2 && rep[2] == 15 && rep[3] == 16 && rep[4] == 1 && rep[5] == 1001);
    CHECK(!memcmp(ro + 128, fp_be, sizeof(fp_be)));
    CHECK(!I_RpcFreeBuffer(&msg));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));

    // 6. Unsupported DataRepresentation (EBCDIC 0x01, VAX float 0x0110) returns RPC_S_CANNOT_SUPPORT.
    msg.ProcNum = 0;
    msg.Buffer = null_be;
    msg.BufferLength = 12;
    msg.DataRepresentation = 0x01u;
    CHECK(call_srv_expect(&msg, 0) == RPC_S_CANNOT_SUPPORT);
    msg.DataRepresentation = 0x0110u;
    CHECK(call_srv_expect(&msg, 0) == RPC_S_CANNOT_SUPPORT);
    return 0;
}

int main(void) {
    HMODULE rpc = GetModuleHandleA("rpcrt4.dll");
    CHECK(rpc != NULL);
    pRpcAsyncInitializeHandle = (void *)GetProcAddress(rpc, "RpcAsyncInitializeHandle");
    pRpcAsyncCompleteCall = (void *)GetProcAddress(rpc, "RpcAsyncCompleteCall");
    pRpcAsyncAbortCall = (void *)GetProcAddress(rpc, "RpcAsyncAbortCall");
    pRpcAsyncGetCallStatus = (void *)GetProcAddress(rpc, "RpcAsyncGetCallStatus");
    pNdrAsyncClientCall = (void *)GetProcAddress(rpc, "NdrAsyncClientCall");
    pNdr64AsyncClientCall = (void *)GetProcAddress(rpc, "Ndr64AsyncClientCall");
    pNdrAsyncServerCall = (void *)GetProcAddress(rpc, "NdrAsyncServerCall");
    CHECK(pRpcAsyncInitializeHandle && pRpcAsyncCompleteCall && pRpcAsyncAbortCall &&
          pRpcAsyncGetCallStatus && pNdrAsyncClientCall && pNdr64AsyncClientCall && pNdrAsyncServerCall);

    SERVER_ROUTINE managers[] = {
        (SERVER_ROUTINE)op_up_fp,
        (SERVER_ROUTINE)op_strings,
        (SERVER_ROUTINE)op_indirect,
        (SERVER_ROUTINE)op_grow_arr,
        (SERVER_ROUTINE)op_cvar_off,
        (SERVER_ROUTINE)op_be_mix,
        (SERVER_ROUTINE)op_async,
        (SERVER_ROUTINE)op_cvar_reply_unused,
    };
    RPC_DISPATCH_FUNCTION disp_fns[] = {
        NdrServerCallAll, NdrServerCallAll, NdrServerCallAll, NdrServerCallAll,
        NdrServerCallAll, NdrServerCallAll, pNdrAsyncServerCall, custom_cvar_dispatch,
    };
    RPC_DISPATCH_TABLE dispatch = {8, disp_fns, 0};
    MIDL_SERVER_INFO server = {
        .pStubDesc = &stub,
        .DispatchTable = managers,
        .ProcString = format,
        .FmtStringOffset = offsets,
    };
    iface.DispatchTable = &dispatch;
    iface.InterpreterInfo = &server;
    iface.DefaultManagerEpv = (RPC_MGR_EPV *)managers;

    char ep[64];
    snprintf(ep, sizeof(ep), "corpus-seq-ext-%lu", (unsigned long)GetCurrentProcessId());
    RPC_CSTR sb = NULL;
    RPC_BINDING_HANDLE h = NULL;
    CHECK(!RpcStringBindingComposeA(NULL, (RPC_CSTR)"ncalrpc", NULL, (RPC_CSTR)ep, NULL, &sb));
    CHECK(!RpcBindingFromStringBindingA(sb, &h) && !RpcStringFreeA(&sb));

    // Direct wire, non-zero offset, and big-endian tests (before RpcServerListen
    // so an unexpected unhandled exception terminates without a listening thread).
    CHECK(!test_direct_wire_and_endian(h));

    CHECK(!RpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc", 4, (RPC_CSTR)ep, NULL));
    CHECK(!RpcServerRegisterIf(&iface, NULL, NULL));
    CHECK(!RpcServerListen(1, 4, TRUE));

    MIDL_STUBLESS_PROXY_INFO proxy = {
        .pStubDesc = &stub,
        .ProcFormatString = format,
        .FormatStringOffset = offsets,
    };

    // FC_UP & FC_FP via NdrClientCall3.
    LONG u[] = {3, 4};
    LONG shared[] = {1, 2};
    LONG ret = (LONG)NdrClientCall3(&proxy, 0, NULL, h, 2u, u, shared, shared).Simple;
    CHECK(ret == 8 && shared[0] == 11 && shared[1] == 12);
    LONG d1[] = {1, 2}, d2[] = {5, 6};
    ret = (LONG)NdrClientCall3(&proxy, 0, NULL, h, 2u, (LONG *)NULL, d1, d2).Simple;
    CHECK(ret == 1006 && d1[0] == 101 && d1[1] == 102 && d2[0] == 205 && d2[1] == 206);
    ret = (LONG)NdrClientCall3(&proxy, 0, NULL, h, 2u, (LONG *)NULL, (LONG *)NULL, (LONG *)NULL).Simple;
    CHECK(ret == 1000);

    // [out] and [in, out] sized & fixed strings.
    char sa[16];
    memset(sa, 0x55, sizeof(sa));
    memcpy(sa, "hi", 3);
    WCHAR sw[16];
    memset(sw, 0x55, sizeof(sw));
    char fx[12];
    memset(fx, 0x55, sizeof(fx));
    WCHAR fw[8];
    memset(fw, 0x55, sizeof(fw));
    ret = (LONG)NdrClientCall3(&proxy, 1, NULL, h, 16u, sa, sw, fx, fw).Simple;
    CHECK(ret == 42 && strcmp(sa, "expanded") == 0 && (unsigned char)sa[15] == 0x55);
    CHECK(wcscmp(sw, L"\u03a9-ok") == 0 && sw[15] == 0x5555);
    CHECK(strcmp(fx, "fixed-a") == 0 && (unsigned char)fx[11] == 0x55);
    CHECK(wcscmp(fw, L"fw!") == 0 && fw[7] == 0x5555);

    // Unsized direct [out] conformant string stays rejected with RPC_S_CANNOT_SUPPORT.
    char dummy[8];
    DWORD err = 0;
    __try {
        NdrClientCall2(&stub, bad_out_str_fmt, h, dummy);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        err = GetExceptionCode();
    }
    CHECK(err == RPC_S_CANNOT_SUPPORT);

    // Indirect [out]/[in, out] strings with FC_UP and aliased FC_FP + alloc/free tracking.
    alloc_calls = 0; free_calls = 0;
    char *s_out = (char *)(uintptr_t)0xdeadbeefULL;
    WCHAR in_w[] = L"in";
    WCHAR *w1 = in_w;
    WCHAR *w2 = (WCHAR *)(uintptr_t)0xfeedfaceULL;
    ret = (LONG)NdrClientCall3(&proxy, 2, NULL, h, 0u, &s_out, &w1, &w2).Simple;
    CHECK(ret == 11 && s_out == NULL && w1 != NULL && w1 == w2 && wcscmp(w1, L"shared-fp") == 0);
    // 1 server alloc + 1 client alloc (aliased w1/w2 allocated once); 1 server free (freed once, not twice).
    CHECK(alloc_calls == 2 && free_calls == 1);
    tracked_free(w1);

    alloc_calls = 0; free_calls = 0;
    w1 = NULL;
    ret = (LONG)NdrClientCall3(&proxy, 2, NULL, h, 1u, &s_out, &w1, &w2).Simple;
    CHECK(ret == 22 && s_out != NULL && strcmp(s_out, "alloc") == 0 && w1 == NULL && w2 == NULL);
    CHECK(alloc_calls == 2 && free_calls == 1);
    tracked_free(s_out);

    // In-place server mutation of isolated *w1: server does NOT free its isolated copy.
    alloc_calls = 0; free_calls = 0;
    WCHAR ab[] = L"ab";
    w1 = ab;
    ret = (LONG)NdrClientCall3(&proxy, 2, NULL, h, 2u, &s_out, &w1, &w2).Simple;
    CHECK(ret == 33 && s_out == NULL && w1 != NULL && wcscmp(w1, L"xy") == 0 && w2 == NULL);
    CHECK(alloc_calls == 1 && free_calls == 0);
    tracked_free(w1);

    // Indirect [in, out, size_is(, *n)] LONG **pp growing + FC_DONT_FREE indirect string.
    alloc_calls = 0; free_calls = 0;
    ULONG gn = 2;
    LONG init_arr[] = {7, 9};
    LONG *gpp = init_arr;
    char *df = NULL;
    ret = (LONG)NdrClientCall3(&proxy, 3, NULL, h, &gn, &gpp, &df).Simple;
    CHECK(ret == 55 && gn == 5 && gpp != NULL && gpp[0] == 11 && gpp[4] == 55);
    CHECK(df != NULL && strcmp(df, "static-literal") == 0);
    // Server allocated `grown` (1) and freed `grown` (1), did NOT free `static_dontfree`.
    // Client allocated `gpp` (1) and `df` (1). Total allocs = 3, frees = 1.
    CHECK(alloc_calls == 3 && free_calls == 1);
    tracked_free(gpp);
    tracked_free(df);

    // Client-side non-zero varying array offset from custom server dispatch (op 7).
    BYTE cbuf[6] = {'a', 'b', 'c', 'd', 'e', 'f'};
    ULONG cused = 1;
    ret = (LONG)NdrClientCall3(&proxy, 7, NULL, h, cbuf, 6u, &cused).Simple;
    CHECK(ret == 77 && cused == 2 && !memcmp(cbuf, "abZYef", 6));
    // Empty non-zero offset slice leaves caller buffer untouched.
    BYTE cbuf9[9];
    memset(cbuf9, 'K', 9);
    cused = 0;
    ret = (LONG)NdrClientCall3(&proxy, 7, NULL, h, cbuf9, 9u, &cused).Simple;
    CHECK(ret == 88 && cused == 0 && cbuf9[0] == 'K' && cbuf9[2] == 'K');
    // Out-of-bounds offset + actual > max raises RPC_X_BAD_STUB_DATA without touching buffer.
    BYTE cbuf7[7];
    memset(cbuf7, 'M', 7);
    cused = 1;
    err = 0;
    __try {
        NdrClientCall3(&proxy, 7, NULL, h, cbuf7, 7u, &cused);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        err = GetExceptionCode();
    }
    CHECK(err == RPC_X_BAD_STUB_DATA && cused == 1 && cbuf7[5] == 'M');

    // Async NDR sequence parameters via NdrAsyncClientCall and Ndr64AsyncClientCall.
    alloc_calls = 0; free_calls = 0;
    RPC_ASYNC_STATE as = {0};
    CHECK(!pRpcAsyncInitializeHandle(&as, sizeof(as)));
    LONG a_arr[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    char a_msg[8];
    memset(a_msg, 'Q', sizeof(a_msg));
    char *a_str = (char *)(uintptr_t)0x1234ULL;
    pNdrAsyncClientCall(&stub, format + 348, &as, h, 8u, a_arr, a_msg, &a_str);
    CHECK(pRpcAsyncGetCallStatus(&as) == RPC_S_OK);
    // Caller outputs must remain untouched until RpcAsyncCompleteCall succeeds.
    CHECK(a_arr[0] == 1 && a_msg[0] == 'Q' && a_str == (char *)(uintptr_t)0x1234ULL);
    CHECK(alloc_calls == 1 && free_calls == 1); // only server's alloc+free happened so far
    // Invalid NULL reply pointer returns RPC_S_INVALID_ARG and retains the reply.
    CHECK(pRpcAsyncCompleteCall(&as, NULL) == RPC_S_INVALID_ARG);
    CHECK(a_arr[0] == 1 && a_msg[0] == 'Q' && a_str == (char *)(uintptr_t)0x1234ULL);
    LONG a_ret = 0;
    CHECK(pRpcAsyncCompleteCall(&as, &a_ret) == RPC_S_OK);
    CHECK(a_ret == 108 && a_arr[0] == 3 && a_arr[7] == 24 && strcmp(a_msg, "n=8") == 0);
    CHECK(a_str != NULL && strcmp(a_str, "async") == 0 && alloc_calls == 2);
    tracked_free(a_str);

    // Ndr64AsyncClientCall with success and with server abort.
    LONG b_arr[4] = {2, 4, 6, 8};
    char b_msg[4] = {'X', 'X', 'X', 'X'};
    char *b_str = NULL;
    pNdr64AsyncClientCall(&proxy, 6, NULL, &as, h, 4u, b_arr, b_msg, &b_str);
    CHECK(b_arr[0] == 2 && b_msg[0] == 'X' && b_str == NULL);
    CHECK(pRpcAsyncCompleteCall(&as, &a_ret) == RPC_S_OK);
    CHECK(a_ret == 104 && b_arr[0] == 6 && b_arr[3] == 24 && strcmp(b_msg, "n=4") == 0 && b_str && strcmp(b_str, "async") == 0);
    tracked_free(b_str);

    LONG ab_arr[99] = {0};
    ab_arr[0] = 77;
    char ab_msg[99];
    memset(ab_msg, 'Z', sizeof(ab_msg));
    char *ab_str = (char *)(uintptr_t)0x5678ULL;
    pNdr64AsyncClientCall(&proxy, 6, NULL, &as, h, 99u, ab_arr, ab_msg, &ab_str);
    CHECK(pRpcAsyncGetCallStatus(&as) == RPC_S_ACCESS_DENIED);
    CHECK(pRpcAsyncCompleteCall(&as, &a_ret) == RPC_S_ACCESS_DENIED);
    CHECK(ab_arr[0] == 77 && ab_msg[0] == 'Z' && ab_str == (char *)(uintptr_t)0x5678ULL);

    CHECK(!RpcBindingFree(&h));
    CHECK(!RpcMgmtStopServerListening(NULL));
    CHECK(!RpcMgmtWaitServerListen());
    CHECK(!RpcServerUnregisterIf(&iface, NULL, TRUE));
    CHECK(srv_failed == 0 && srv_calls == 16);
    puts("PASS ndr_sequences_ext");
    return 0;
}
