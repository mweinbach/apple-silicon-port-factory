// Local synchronous Win64 Oi2 sequence calls over NDR32.
// No host pointers cross the transport.
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <stdalign.h>

static RPC_SERVER_INTERFACE iface = {
    .Length = sizeof(RPC_SERVER_INTERFACE),
    .InterfaceId = {{0xb557252c, 0xcdd7, 0x4089, {0xb3, 0x27, 0x44, 0x72, 0x3e, 0xa5, 0x31, 0xb4}}, {1, 0}},
    .TransferSyntax = {{0x8a885d04, 0x1ceb, 0x11c9, {0x9f, 0xe8, 8, 0, 0x2b, 0x10, 0x48, 0x60}}, {2, 0}},
};

// NDR32 /Oif procedure headers with an explicit primitive binding handle at
// stack offset 0 and a 10-byte x64 extension header (HasNewCorrDesc).
#define PROC(op, flags, nparams, stack_bytes)                                                  \
    0, 0x48, 0, 0, 0, 0, (op), 0, (stack_bytes), 0, 0x32, 0, 0, 0, 0, 0, 0, 0, (flags),       \
        (nparams), 10, 1, 0, 0, 0, 0, 0, 0, 0, 0
#define RESULT_AT(off) 0x70, 0, (off), 0, 8, 0

static const unsigned char format[] = {
    // 0 (off 0): LONG sum_array(h, in ULONG n, in LONG *p, out LONG *sum)
    PROC(0, 0x46, 4, 40),
    0x48, 0, 8, 0, 9, 0,
    0x0b, 1, 16, 0, 0, 0,
    0x50, 0x21, 24, 0, 8, 0,
    RESULT_AT(32),
    // 1 (off 54): LONG shrink(h, in/out BYTE *p, in ULONG cap, in/out ULONG *used)
    PROC(1, 0x47, 4, 40),
    0x1b, 1, 8, 0, 12, 0,
    0x48, 0, 16, 0, 9, 0,
    0x58, 1, 24, 0, 9, 0,
    RESULT_AT(32),
    // 2 (off 108): LONG measure(h, in char *a, in WCHAR *w, out ULONG *len)
    PROC(2, 0x46, 4, 40),
    0x0b, 1, 8, 0, 30, 0,
    0x0b, 1, 16, 0, 32, 0,
    0x50, 0x21, 24, 0, 9, 0,
    RESULT_AT(32),
    // 3 (off 162): LONG sum_hyper_after(h, in ULONG n, in INT64 *p, out INT64 *out)
    PROC(3, 0x46, 4, 40),
    0x48, 0, 8, 0, 9, 0,
    0x0b, 1, 16, 0, 34, 0,
    0x50, 0x21, 24, 0, 0x0b, 0,
    RESULT_AT(32),
    // 4 (off 216): LONG sum_hyper_first(h, in INT64 *p, in ULONG n, out INT64 *out)
    PROC(4, 0x46, 4, 40),
    0x0b, 1, 8, 0, 46, 0,
    0x48, 0, 16, 0, 9, 0,
    0x50, 0x21, 24, 0, 0x0b, 0,
    RESULT_AT(32),
    // 5 (off 270): LONG reverse_arr(h, in BYTE src[], in ULONG n, out BYTE dst[8], out ULONG *out_len)
    // Uses array-syntax attrs (0x000b, 0x0013) without IsSimpleRef and constant conformance.
    PROC(5, 0x47, 5, 48),
    0x0b, 0, 8, 0, 58, 0,
    0x48, 0, 16, 0, 9, 0,
    0x13, 0, 24, 0, 70, 0,
    0x50, 0x21, 32, 0, 9, 0,
    RESULT_AT(40),
};
static const unsigned short offsets[] = {0, 54, 108, 162, 216, 270};
static const unsigned char types[] = {
    // 0: FC_CARRAY of LONG, size_is(slot 8)
    0x1b, 3, 4, 0, 0x29, 0, 8, 0, 0, 0, 8, 0x5b,
    // 12: FC_CVARRAY of BYTE, size_is(slot 16), length_is(*slot 24)
    0x1c, 0, 1, 0, 0x29, 0, 16, 0, 0, 0, 0x29, 0x54, 24, 0, 0, 0, 1, 0x5b,
    // 30: FC_C_CSTRING, 32: FC_C_WSTRING
    0x22, 0x5c, 0x25, 0x5c,
    // 34: FC_CARRAY of FC_HYPER (align 7, size 8), size_is(slot 8)
    0x1b, 7, 8, 0, 0x29, 0, 8, 0, 0, 0, 0x0b, 0x5b,
    // 46: FC_CARRAY of FC_HYPER (align 7, size 8), size_is(slot 16)
    0x1b, 7, 8, 0, 0x29, 0, 16, 0, 0, 0, 0x0b, 0x5b,
    // 58: FC_CARRAY of BYTE, size_is(slot 16)
    0x1b, 0, 1, 0, 0x29, 0, 16, 0, 0, 0, 1, 0x5b,
    // 70: FC_CVARRAY of BYTE, size_is(8), length_is(*slot 32)
    0x1c, 0, 1, 0, 0x40, 0, 8, 0, 0, 0, 0x29, 0x54, 32, 0, 0, 0, 1, 0x5b,
};
static MIDL_STUB_DESC stub = {.RpcInterfaceInformation = &iface, .pFormatTypes = types};
static volatile LONG calls, failed;

static LONG WINAPI sum_array(handle_t h, ULONG n, const LONG *p, LONG *sum) {
    ++calls;
    if (!h || n != 3 || !p || !sum || p[1] != -4) {
        ++failed;
        return -1;
    }
    *sum = p[0] + p[1] + p[2];
    return 123;
}

static LONG WINAPI shrink(handle_t h, BYTE *p, ULONG cap, ULONG *used) {
    ++calls;
    if (h && p && used && cap == 6 && *used == 3 && p[0] == '!') {
        p[0] = 'Q';
        *used = 7; // A reply cannot enlarge the original allocation.
        return 99;
    }
    if (!h || !p || !used || cap != 6 || *used != 3 || memcmp(p, "abc", 3) || p[3] || p[5]) {
        ++failed;
        return -1;
    }
    p[0] = 'x';
    p[1] = 'y';
    p[2] = 'z';
    *used = 2;
    return 77;
}

static LONG WINAPI measure(handle_t h, const char *a, const WCHAR *w, ULONG *len) {
    ++calls;
    if (!h || !a || !w || !len || strcmp(a, "hello") || wcscmp(w, L"\u03a9BC")) {
        ++failed;
        return -1;
    }
    *len = (ULONG)(strlen(a) + wcslen(w));
    return 88;
}

static LONG WINAPI sum_hyper_after(handle_t h, ULONG n, const INT64 *p, INT64 *out) {
    ++calls;
    if (!h || !p || !out) {
        ++failed;
        return -1;
    }
    INT64 acc = 0;
    for (ULONG i = 0; i < n; ++i) acc += p[i];
    *out = acc;
    return 33;
}

static LONG WINAPI sum_hyper_first(handle_t h, const INT64 *p, ULONG n, INT64 *out) {
    ++calls;
    if (!h || !p || !out) {
        ++failed;
        return -1;
    }
    INT64 acc = 0;
    for (ULONG i = 0; i < n; ++i) acc += p[i];
    *out = acc;
    return 44;
}

static LONG WINAPI reverse_arr(handle_t h, const BYTE *src, ULONG n, BYTE *dst, ULONG *out_len) {
    ++calls;
    if (!h || !src || !dst || !out_len || n > 8) {
        ++failed;
        return -1;
    }
    for (ULONG i = 0; i < 8; ++i) {
        if (dst[i] != 0) {
            ++failed;
            return -2;
        }
    }
    for (ULONG i = 0; i < n; ++i) dst[i] = src[n - 1 - i];
    *out_len = n;
    return 55;
}

static LONG RPC_ENTRY allow(RPC_IF_HANDLE spec, void *binding) {
    UUID object;
    if (spec != &iface || RpcBindingInqObject(binding, &object) != RPC_S_OK)
        return RPC_S_ACCESS_DENIED;
    return RPC_S_OK;
}

static volatile LONG finally_hits;
static volatile DWORD caught_code;

// Reject malformed input before manager entry without losing the caller buffer.
__attribute__((noinline)) static void invoke_bad(RPC_MESSAGE *msg) {
    __try {
        NdrServerCall2(msg);
    } __finally {
        if (AbnormalTermination()) finally_hits++;
    }
}

__attribute__((noinline)) static int expect_bad(RPC_MESSAGE *msg) {
    void *saved = msg->Buffer;
    unsigned int len = msg->BufferLength;
    LONG before = calls, cleanups = finally_hits;
    caught_code = 0;
    __try {
        invoke_bad(msg);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        caught_code = GetExceptionCode();
    }
    if (caught_code != RPC_X_BAD_STUB_DATA || calls != before || finally_hits != cleanups + 1 ||
        msg->Buffer != saved || msg->BufferLength != len) {
        fprintf(stderr, "malformed op=%lu input=%u exception=%lx calls=%ld finally=%ld\n",
                (unsigned long)msg->ProcNum, len, (unsigned long)caught_code, (long)calls,
                (long)finally_hits);
    }
    CHECK(caught_code == RPC_X_BAD_STUB_DATA && calls == before && finally_hits == cleanups + 1);
    CHECK(msg->Buffer == saved && msg->BufferLength == len);
    return 0;
}

static int dispatch_sequences(const char *endpoint) {
    RPC_CSTR text = NULL;
    RPC_BINDING_HANDLE h = NULL;
    CHECK(!RpcStringBindingComposeA(NULL, (RPC_CSTR)"ncalrpc", NULL, (RPC_CSTR)endpoint, NULL, &text));
    CHECK(!RpcBindingFromStringBindingA(text, &h) && !RpcStringFreeA(&text));

    // Use literal NDR32 wire bytes so matching codec bugs cannot hide.
    alignas(8) ULONG simple[] = {3, 3, 12, (ULONG)-4, 9};
    alignas(8) ULONG varying[] = {6, 0, 3, 0x00636261, 6, 3};
    alignas(8) ULONG strings[] = {6, 0, 6, 0x6c6c6568, 0x0000006f, 4, 0, 4, 0x004203a9, 0x00000043};
    // Op 3: n=2 (0..4), max=2 (4..8), NO pad, two INT64s (8..24).
    alignas(8) ULONG hyper_after[] = {2, 2, 0x00000002u, 0x00000001u, 0x00000003u, 0x00000004u};
    // Op 4: max=2 (0..4), 4-byte zero pad (4..8), two INT64s (8..24), n=2 (24..28).
    alignas(8) ULONG hyper_first[] = {2, 0, 0x00000005u, 0x00000001u, 0x00000006u, 0x00000002u, 2};
    // Op 4 empty: max=0 (0..4), 4-byte pad (4..8), n=0 (8..12).
    alignas(8) ULONG hyper_first_empty[] = {0, 0, 0};
    // Op 5: src max=5, "abcde", pad 3, n=5 -> 16 bytes.
    alignas(8) unsigned char rev_req[16] = {
        5, 0, 0, 0, 'a', 'b', 'c', 'd', 'e', 0, 0, 0, 5, 0, 0, 0,
    };

    void *requests[] = {simple, varying, strings, hyper_after, hyper_first, hyper_first_empty, rev_req};
    ULONG proc_nums[] = {0, 1, 2, 3, 4, 4, 5};
    ULONG lengths[] = {
        sizeof(simple), sizeof(varying), sizeof(strings), sizeof(hyper_after),
        sizeof(hyper_first), sizeof(hyper_first_empty), sizeof(rev_req),
    };
    ULONG reply_lens[] = {8, 24, 8, 12, 12, 12, 28};
    ULONG rep0[] = {17, 123};
    ULONG rep1[] = {6, 0, 2, 0x00007978, 2, 77};
    ULONG rep2[] = {8, 88};
    ULONG rep3[] = {0x00000005u, 0x00000005u, 33};
    ULONG rep4[] = {0x0000000bu, 0x00000003u, 44};
    ULONG rep4e[] = {0, 0, 44};
    unsigned char rep5[28] = {
        8, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 'e', 'd', 'c', 'b', 'a', 0, 0, 0, 5, 0, 0, 0, 55, 0, 0, 0,
    };
    const void *replies[] = {rep0, rep1, rep2, rep3, rep4, rep4e, rep5};

    RPC_MESSAGE msg = {
        .Handle = h,
        .DataRepresentation = NDR_LOCAL_DATA_REPRESENTATION,
        .TransferSyntax = &iface.TransferSyntax,
        .RpcInterfaceInformation = &iface,
    };

    msg.Buffer = simple;
    msg.BufferLength = sizeof(simple) - 1;
    CHECK(!expect_bad(&msg));
    msg.BufferLength = sizeof(simple);
    simple[0] = 4; // scalar and conformance disagree
    CHECK(!expect_bad(&msg));
    simple[0] = 3;
    simple[1] = 0xffffffffu;
    CHECK(!expect_bad(&msg));
    simple[1] = 3;

    msg.ProcNum = 1;
    msg.Buffer = varying;
    msg.BufferLength = sizeof(varying);
    varying[1] = 4; // offset + variance exceeds conformance
    CHECK(!expect_bad(&msg));
    varying[1] = 0;
    varying[2] = 7; // variance exceeds conformance
    CHECK(!expect_bad(&msg));
    varying[2] = 3;
    varying[5] = 2; // correlation is a subsequent simple-ref count
    CHECK(!expect_bad(&msg));
    varying[5] = 3;

    msg.ProcNum = 2;
    msg.Buffer = strings;
    msg.BufferLength = sizeof(strings);
    strings[9] = 0x00410043; // missing terminating wide NUL
    CHECK(!expect_bad(&msg));
    strings[9] = 0x00000043;
    strings[3] = 0x006c6568; // embedded NUL
    CHECK(!expect_bad(&msg));
    strings[3] = 0x6c6c6568;

    // Empty 8-byte FC_CARRAY at offset 0 still requires its 4-byte alignment pad.
    msg.ProcNum = 4;
    msg.Buffer = hyper_first_empty;
    msg.BufferLength = 8;
    CHECK(!expect_bad(&msg));
    CHECK(calls == 0 && finally_hits == 9);

    for (ULONG i = 0; i < 7; ++i) {
        msg.ProcNum = proc_nums[i];
        msg.Buffer = requests[i];
        msg.BufferLength = lengths[i];
        if (i == 1) NdrServerCallAll(&msg);
        else NdrServerCall2(&msg);
        CHECK(msg.Buffer && msg.Buffer != requests[i]);
        CHECK(msg.BufferLength == reply_lens[i]);
        CHECK(!memcmp(msg.Buffer, replies[i], msg.BufferLength));
        CHECK(!I_RpcFreeBuffer(&msg));
    }
    CHECK(varying[3] == 0x00636261 && varying[5] == 3);
    CHECK(!RpcBindingFree(&h));
    return 0;
}

static int client(const char *endpoint) {
    RPC_CSTR text = NULL;
    RPC_BINDING_HANDLE binding = NULL;
    CHECK(!RpcStringBindingComposeA(NULL, (RPC_CSTR)"ncalrpc", NULL, (RPC_CSTR)endpoint, NULL, &text));
    CHECK(!RpcBindingFromStringBindingA(text, &binding));
    CHECK(!RpcStringFreeA(&text));
    CHECK(!RpcBindingSetAuthInfoExA(binding, NULL, RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                                    RPC_C_AUTHN_WINNT, NULL, RPC_C_AUTHZ_NONE, NULL));
    CHECK(!RpcMgmtIsServerListening(binding));
    MIDL_STUBLESS_PROXY_INFO proxy = {
        .pStubDesc = &stub,
        .ProcFormatString = format,
        .FormatStringOffset = offsets,
    };

    LONG values[] = {12, -4, 9};
    LONG sum = 0;
    CLIENT_CALL_RETURN ret = NdrClientCall3(&proxy, 0, NULL, binding, 3u, values, &sum);
    CHECK(ret.Simple == 123 && sum == 17);

    // Null top-level array reference raises RPC_X_NULL_REF_POINTER before transport.
    DWORD null_err = 0;
    __try {
        NdrClientCall3(&proxy, 0, NULL, binding, 3u, (const LONG *)NULL, &sum);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        null_err = GetExceptionCode();
    }
    CHECK(null_err == RPC_X_NULL_REF_POINTER && sum == 17);

    BYTE dest[] = "abcDEF";
    ULONG used = 3;
    ret = NdrClientCall3(&proxy, 1, NULL, binding, dest, 6u, &used);
    CHECK(ret.Simple == 77 && used == 2 && !memcmp(dest, "xycDEF", sizeof(dest)));

    BYTE outlier[] = "!bcDEF";
    ULONG before = 3;
    DWORD error = 0;
    __try {
        NdrClientCall3(&proxy, 1, NULL, binding, outlier, 6u, &before);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        error = GetExceptionCode();
    }
    CHECK(error == RPC_X_BAD_STUB_DATA && !memcmp(outlier, "!bcDEF", sizeof(outlier)) && before == 3);

    // Wide string ending at the exact end of a readable page before PAGE_NOACCESS.
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    DWORD ps = si.dwPageSize;
    BYTE *pages = VirtualAlloc(NULL, (SIZE_T)ps * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + ps, ps, PAGE_NOACCESS, &old_prot));
    const WCHAR wide_lit[] = L"\u03a9BC";
    BYTE *edge_w = pages + ps - sizeof(wide_lit);
    memcpy(edge_w, wide_lit, sizeof(wide_lit));
    ULONG chars = 0;
    ret = NdrClientCall3(&proxy, 2, NULL, binding, "hello", edge_w, &chars);
    CHECK(ret.Simple == 88 && chars == 8);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    INT64 h_vals[] = {0x0000000100000002LL, 0x0000000400000003LL};
    INT64 h_sum = 0;
    ret = NdrClientCall3(&proxy, 3, NULL, binding, 2u, h_vals, &h_sum);
    CHECK(ret.Simple == 33 && h_sum == 0x0000000500000005LL);
    ret = NdrClientCall3(&proxy, 4, NULL, binding, h_vals, 2u, &h_sum);
    CHECK(ret.Simple == 44 && h_sum == 0x0000000500000005LL);
    ret = NdrClientCall3(&proxy, 4, NULL, binding, h_vals, 0u, &h_sum);
    CHECK(ret.Simple == 44 && h_sum == 0);

    // Array-syntax attrs without IsSimpleRef, constant conformance, and [out] length_is.
    BYTE rev_out[10];
    memset(rev_out, 0x55, sizeof(rev_out));
    ULONG rev_len = 0xdeadbeefu;
    ret = NdrClientCall3(&proxy, 5, NULL, binding, "abcde", 5u, rev_out + 1, &rev_len);
    CHECK(ret.Simple == 55 && rev_len == 5 && !memcmp(rev_out, "\x55" "edcbaUUUU", 10));

    CHECK(!RpcBindingFree(&binding));
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "client")) {
        CHECK(argc == 3);
        return client(argv[2]);
    }
    char endpoint[64];
    snprintf(endpoint, sizeof(endpoint), "corpus-seq-%lu", (unsigned long)GetCurrentProcessId());
    SERVER_ROUTINE managers[] = {
        (SERVER_ROUTINE)sum_array,
        (SERVER_ROUTINE)shrink,
        (SERVER_ROUTINE)measure,
        (SERVER_ROUTINE)sum_hyper_after,
        (SERVER_ROUTINE)sum_hyper_first,
        (SERVER_ROUTINE)reverse_arr,
    };
    MIDL_SERVER_INFO server = {
        .pStubDesc = &stub,
        .DispatchTable = managers,
        .ProcString = format,
        .FmtStringOffset = offsets,
    };
    RPC_DISPATCH_TABLE dispatch = {.DispatchTableCount = 6};
    iface.DispatchTable = &dispatch;
    iface.InterpreterInfo = &server;
    CHECK(!dispatch_sequences(endpoint));
    CHECK(!RpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc", 4, (RPC_CSTR)endpoint, NULL));
    CHECK(!RpcServerRegisterAuthInfoA(NULL, RPC_C_AUTHN_WINNT, NULL, NULL));
    CHECK(!RpcServerRegisterIf2(&iface, NULL, NULL, RPC_IF_ALLOW_SECURE_ONLY, 4, 1024, allow));
    CHECK(!RpcServerListen(1, 4, TRUE));

    wchar_t exe[MAX_PATH], cmd[512];
    CHECK(GetModuleFileNameW(NULL, exe, MAX_PATH));
    CHECK(swprintf(cmd, 512, L"\"%ls\" client %hs", exe, endpoint) > 0);
    STARTUPINFOW si = {.cb = sizeof(si)};
    PROCESS_INFORMATION pi = {0};
    CHECK(CreateProcessW(exe, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi));
    CHECK(WaitForSingleObject(pi.hProcess, 20000) == WAIT_OBJECT_0);
    DWORD code = 0;
    CHECK(GetExitCodeProcess(pi.hProcess, &code) && code == 0);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    CHECK(!RpcMgmtStopServerListening(NULL));
    CHECK(!RpcMgmtWaitServerListen());
    CHECK(!RpcServerUnregisterIf(&iface, NULL, TRUE));
    CHECK(!failed && calls == 15);
    puts("PASS ndr_sequences");
    return 0;
}
