// Dynamic Win64 guest test for retail-verified system content rect syscalls:
//   win32u.dll!NtUserSetSystemContentRects (win32kbase.sys 10.0.26100.863 RVA 0x1d7000)
//   win32u.dll!NtUserGetSystemContentRects (win32kbase.sys 10.0.26100.863 RVA 0x1d41b0)
//
// Retail x64 contract (win32kbase.sys 10.0.26100.863, ImageBase 0x1c0000000):
// - NtUserSetSystemContentRects(UINT count, const RECT *rects) -> BOOL (exact 0/1):
//   1. Calls CheckCapability(L"windowManagementSystem") (RVA 0x195b30 ->
//      RtlCapabilityCheck(NULL, &us, &has)); failure or !has fails BEFORE parameter
//      or pointer checks with UserSetLastError(ERROR_ACCESS_DENIED = 5), returns 0.
//   2. Rejects count > 4 (unsigned 32-bit), count == 0, or rects == NULL with
//      UserSetLastError(ERROR_INVALID_PARAMETER = 87), returns 0, preserving state.
//   3. Under SEH scope[0] (filter 0x2559d5 -> target 0x1d7259..0x1d72f1 ->
//      UserSetLastError(ERROR_INVALID_PARAMETER = 87), returns 0):
//      - Enforces 4-byte alignment on native x64 (non-WoW64) via
//        ExRaiseDatatypeMisalignment.
//      - Probes [rects, rects + count*16) < MmUserProbeAddress (no wrap) and
//        copies count*16 bytes (read-only pages allowed, flush guard boundary allowed).
//   4. Stores count and verbatim RECT[count] bytes via CContentRects::SetContentRects
//      (0x1c8234 -> CContentRects::Set 0x1c8148, session-wide singleton 0x19fd40),
//      accepting arbitrary signed LONG coordinates, returning exact 1 (TRUE), and
//      preserving caller LastError on success.
// - NtUserGetSystemContentRects(UINT *count, RECT *rects) -> BOOL (exact 0/1):
//   1. No capability gate; rejects count == NULL with ERROR_INVALID_PARAMETER (87).
//   2. When rects == NULL: queries CContentRects::GetCount (0x1c8108), writes *count
//      under SEH scope[0] (fault -> ERROR_INVALID_PARAMETER = 87, returns 0),
//      returns exact 1 (TRUE) preserving caller LastError.
//   3. When rects != NULL:
//      - Under SEH scope[1] (fault -> ERROR_INVALID_PARAMETER = 87, returns 0,
//        leaving *count unchanged): reads cap = *count and calls
//        ProbeForWrite(rects, (uint64_t)cap * 16, 4) (when cap > 0, checks 4-byte
//        alignment and full cap*16 writable bytes BEFORE capacity check).
//      - Calls CContentRects::GetContentRects (0x1c8090 -> CContentRects::Get 0x1c7ef0).
//      - Under SEH scope[2] (fault -> ERROR_INVALID_PARAMETER = 87, returns 0):
//        writes *count = stored_count FIRST, then if cap >= stored_count copies
//        stored_count*16 bytes into rects (leaving trailing slots [stored_count..cap)
//        untouched).
//      - If cap < stored_count: leaves rects untouched, sets ERROR_INSUFFICIENT_BUFFER
//        (122), returns 0.
//      - If cap >= stored_count: returns exact 1 (TRUE), preserving caller LastError.
//
// Ordering note:
// - Reads initial state via NtUserGetSystemContentRects, then immediately invokes
//   NtUserSetSystemContentRects on valid inputs so unimplemented Wine stub thunks
//   reproduce the stub exception on the first Set call.
#undef _WIN32_WINNT
#include "check.h"
#include <limits.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define BIND(mod, type, var, sym)                               \
    type var = (type)(void *)GetProcAddress((mod), #sym);       \
    CHECK_CLEAN((var) != NULL)

#define Z_PAGE_STRIDE            0x4000u
#define Z_TOKEN_ALL_ACCESS       0x000F01FFu
#define Z_TOKEN_IMPERSONATION    2u
#define Z_SECURITY_IMPERSONATION 2u

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif

typedef BOOL (WINAPI *fn_NtUserSetSystemContentRects)(UINT count, const RECT *rects);
typedef BOOL (WINAPI *fn_NtUserGetSystemContentRects)(UINT *count, RECT *rects);

typedef BOOL (WINAPI *fn_OpenProcessToken)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *fn_DuplicateTokenEx)(HANDLE, DWORD, LPVOID, DWORD, DWORD, PHANDLE);
typedef BOOL (WINAPI *fn_CreateRestrictedToken)(
    HANDLE, DWORD, DWORD, const void *, DWORD, const void *, DWORD, const void *, PHANDLE);
typedef BOOL (WINAPI *fn_SetThreadToken)(const HANDLE *, HANDLE);
typedef BOOL (WINAPI *fn_ImpersonateAnonymousToken)(HANDLE);
typedef BOOL (WINAPI *fn_RevertToSelf)(void);

typedef struct {
    const void *Sid;
    DWORD Attributes;
    DWORD Pad;
} Z_SID_AND_ATTRIBUTES;

_Static_assert(sizeof(RECT) == 16, "RECT must be 16 bytes");
_Static_assert(sizeof(UINT) == 4, "UINT must be 4 bytes");
_Static_assert(sizeof(Z_SID_AND_ATTRIBUTES) == 16, "SID_AND_ATTRIBUTES must be 16 bytes");

// S-1-5-4 (NT AUTHORITY\INTERACTIVE)
static const BYTE kSidInteractive[12] = {
    1, 1, 0, 0, 0, 0, 0, 5, 4, 0, 0, 0
};
// S-1-5-32-544 (BUILTIN\Administrators)
static const BYTE kSidAdministrators[16] = {
    1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 0x02, 0, 0
};

typedef struct {
    fn_RevertToSelf revert;
    fn_NtUserSetSystemContentRects set_rects;
    int impersonating;
    int restore_init;
    UINT init_cnt;
    RECT init_rects[4];
    HANDLE handles[6];
    size_t handle_count;
    void *rw_region;
    void *ro_region;
} CleanupCtx;

static void track_handle(CleanupCtx *ctx, HANDLE h) {
    if (h != NULL && ctx->handle_count < (sizeof(ctx->handles) / sizeof(ctx->handles[0]))) {
        ctx->handles[ctx->handle_count++] = h;
    }
}

static void cleanup_guest(CleanupCtx *ctx) {
    if (ctx->impersonating && ctx->revert != NULL) {
        ctx->revert();
        ctx->impersonating = 0;
    }
    if (ctx->restore_init && ctx->set_rects != NULL &&
        ctx->init_cnt >= 1u && ctx->init_cnt <= 4u) {
        (void)ctx->set_rects(ctx->init_cnt, ctx->init_rects);
        ctx->restore_init = 0;
    }
    for (size_t i = 0; i < ctx->handle_count; ++i) {
        if (ctx->handles[i] != NULL) {
            CloseHandle(ctx->handles[i]);
            ctx->handles[i] = NULL;
        }
    }
    ctx->handle_count = 0;
    if (ctx->rw_region != NULL) {
        VirtualFree(ctx->rw_region, 0, MEM_RELEASE);
        ctx->rw_region = NULL;
    }
    if (ctx->ro_region != NULL) {
        VirtualFree(ctx->ro_region, 0, MEM_RELEASE);
        ctx->ro_region = NULL;
    }
}

#define CHECK_CLEAN(expr) do { if (!(expr)) { \
    fprintf(stderr, "FAIL: line %d: %s (last error %lu)\n", __LINE__, #expr, GetLastError()); \
    cleanup_guest(&ctx); \
    return 1; \
} } while (0)

static int rect_eq(const RECT *a, const RECT *b) {
    return a->left == b->left &&
           a->top == b->top &&
           a->right == b->right &&
           a->bottom == b->bottom;
}

static void fill_canary_rects(RECT *buf, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        buf[i].left   = (LONG)(0x51A00001u + (UINT)i * 4u);
        buf[i].top    = (LONG)(0x51A00002u + (UINT)i * 4u);
        buf[i].right  = (LONG)(0x51A00003u + (UINT)i * 4u);
        buf[i].bottom = (LONG)(0x51A00004u + (UINT)i * 4u);
    }
}

static int check_canary_rects(const RECT *buf, size_t start, size_t end) {
    for (size_t i = start; i < end; ++i) {
        if (buf[i].left   != (LONG)(0x51A00001u + (UINT)i * 4u) ||
            buf[i].top    != (LONG)(0x51A00002u + (UINT)i * 4u) ||
            buf[i].right  != (LONG)(0x51A00003u + (UINT)i * 4u) ||
            buf[i].bottom != (LONG)(0x51A00004u + (UINT)i * 4u)) {
            return 0;
        }
    }
    return 1;
}

static int verify_state(
    fn_NtUserGetSystemContentRects pGet,
    UINT expected_cnt,
    const RECT *expected_rects
) {
    const DWORD kSentinel1 = 0x24681357u;
    const DWORD kSentinel2 = 0x31415926u;

    UINT cnt = 0xCAFEBABEu;
    SetLastError(kSentinel1);
    BOOL r = pGet(&cnt, NULL);
    if (r != 1 || cnt != expected_cnt || GetLastError() != kSentinel1) {
        return 0;
    }

    RECT out[4];
    fill_canary_rects(out, 4);
    UINT cap = 4u;
    SetLastError(kSentinel2);
    r = pGet(&cap, out);
    if (r != 1 || cap != expected_cnt || GetLastError() != kSentinel2) {
        return 0;
    }
    for (UINT i = 0; i < expected_cnt; ++i) {
        if (!rect_eq(&out[i], &expected_rects[i])) {
            return 0;
        }
    }
    if (!check_canary_rects(out, expected_cnt, 4u)) {
        return 0;
    }
    return 1;
}

typedef struct {
    fn_NtUserGetSystemContentRects pGet;
    fn_NtUserSetSystemContentRects pSet;
    UINT expect_cnt;
    RECT expect_rects[4];
    UINT write_cnt;
    RECT write_rects[4];
} WorkerArg;

static DWORD WINAPI worker_thread_proc(LPVOID param) {
    const WorkerArg *arg = (const WorkerArg *)param;
    if (!verify_state(arg->pGet, arg->expect_cnt, arg->expect_rects)) {
        return 10u;
    }
    const DWORD kWorkerErr = 0x0ACE1357u;
    SetLastError(kWorkerErr);
    BOOL r = arg->pSet(arg->write_cnt, arg->write_rects);
    if (r != 1 || GetLastError() != kWorkerErr) {
        return 11u;
    }
    if (!verify_state(arg->pGet, arg->write_cnt, arg->write_rects)) {
        return 12u;
    }
    return 0u;
}

int main(void) {
    CleanupCtx ctx;
    memset(&ctx, 0, sizeof(ctx));

    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK_CLEAN(k32 != NULL && w32u != NULL && adv != NULL);
    CHECK_CLEAN(is_port_builtin(k32) && is_port_builtin(w32u));

    BIND(w32u, fn_NtUserSetSystemContentRects, pSet, NtUserSetSystemContentRects);
    BIND(w32u, fn_NtUserGetSystemContentRects, pGet, NtUserGetSystemContentRects);
    ctx.set_rects = pSet;

    BIND(adv, fn_OpenProcessToken, pOpenProcessToken, OpenProcessToken);
    BIND(adv, fn_DuplicateTokenEx, pDuplicateTokenEx, DuplicateTokenEx);
    BIND(adv, fn_CreateRestrictedToken, pCreateRestrictedToken, CreateRestrictedToken);
    BIND(adv, fn_SetThreadToken, pSetThreadToken, SetThreadToken);
    BIND(adv, fn_ImpersonateAnonymousToken, pImpersonateAnonymousToken, ImpersonateAnonymousToken);
    BIND(adv, fn_RevertToSelf, pRevertToSelf, RevertToSelf);
    ctx.revert = pRevertToSelf;

    // 1. Snapshot initial guest state via NtUserGetSystemContentRects before first Set.
    UINT init_cnt = 0xDEADBEEFu;
    SetLastError(0x11112222u);
    BOOL r = pGet(&init_cnt, NULL);
    CHECK_CLEAN(r == 1);
    CHECK_CLEAN(init_cnt <= 4u);
    CHECK_CLEAN(GetLastError() == 0x11112222u);

    ctx.init_cnt = init_cnt;
    if (init_cnt > 0u) {
        UINT cap = init_cnt;
        SetLastError(0x11113333u);
        r = pGet(&cap, ctx.init_rects);
        CHECK_CLEAN(r == 1 && cap == init_cnt && GetLastError() == 0x11113333u);
    }

    // 2. First call to NtUserSetSystemContentRects (reproduces stub exception on
    //    unimplemented runtime; verifies exact TRUE == 1 and preserved LastError).
    static const RECT kRectsA[2] = {
        { -1920, -1080,    0, 1080 },
        {     0,     0, 2560, 1400 }
    };
    SetLastError(0x13572468u);
    r = pSet(2u, kRectsA);
    CHECK_CLEAN(r == 1);
    CHECK_CLEAN(GetLastError() == 0x13572468u);
    if (init_cnt >= 1u && init_cnt <= 4u) {
        ctx.restore_init = 1;
    }
    CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));

    // 3. Valid bounds sweep (count = 1, 4, 3, 2), verbatim arbitrary coordinates
    //    (negative, zero-area, inverted, INT32_MIN/INT32_MAX), shrink/grow transitions,
    //    and insufficient-buffer handling on NtUserGetSystemContentRects.
    static const RECT kRectsOne[1] = {
        { INT_MAX, INT_MIN, -1, 0 }
    };
    SetLastError(0x01020304u);
    r = pSet(1u, kRectsOne);
    CHECK_CLEAN(r == 1 && GetLastError() == 0x01020304u);
    CHECK_CLEAN(verify_state(pGet, 1u, kRectsOne));

    static const RECT kRectsFour[4] = {
        { -3840, -2160, -1920, -1080 },
        {   500,   500,   500,   500 },
        {  1000,   800,   100,   200 },
        {     0,    40,  1920,  1040 }
    };
    SetLastError(0x05060708u);
    r = pSet(4u, kRectsFour);
    CHECK_CLEAN(r == 1 && GetLastError() == 0x05060708u);
    CHECK_CLEAN(verify_state(pGet, 4u, kRectsFour));

    // Insufficient buffer for cap = 0, 1, 2, 3 when stored_count == 4:
    // updates *count = 4, leaves rects untouched, sets ERROR_INSUFFICIENT_BUFFER (122),
    // returns exact 0.
    for (UINT small_cap = 0u; small_cap < 4u; ++small_cap) {
        RECT out[4];
        fill_canary_rects(out, 4);
        UINT cap = small_cap;
        SetLastError(0x090A0B0Cu);
        r = pGet(&cap, out);
        CHECK_CLEAN(r == 0);
        CHECK_CLEAN(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        CHECK_CLEAN(cap == 4u);
        CHECK_CLEAN(check_canary_rects(out, 0u, 4u));
    }

    // Exact-capacity read for count == 4.
    {
        RECT out[4];
        fill_canary_rects(out, 4);
        UINT cap = 4u;
        SetLastError(0x0D0E0F10u);
        r = pGet(&cap, out);
        CHECK_CLEAN(r == 1 && cap == 4u && GetLastError() == 0x0D0E0F10u);
        for (UINT i = 0; i < 4u; ++i) {
            CHECK_CLEAN(rect_eq(&out[i], &kRectsFour[i]));
        }
    }

    // Shrink 4 -> 3 and verify trailing slot [3] is untouched when cap == 4.
    static const RECT kRectsThree[3] = {
        {   10,   20,  640,  480 },
        {  640,   20, 1280,  720 },
        { -800,  100, -100,  600 }
    };
    SetLastError(0x12340003u);
    r = pSet(3u, kRectsThree);
    CHECK_CLEAN(r == 1 && GetLastError() == 0x12340003u);
    CHECK_CLEAN(verify_state(pGet, 3u, kRectsThree));

    // Restore 2-rect baseline kRectsA for Set rejection + preservation checks.
    SetLastError(0x12340002u);
    r = pSet(2u, kRectsA);
    CHECK_CLEAN(r == 1 && GetLastError() == 0x12340002u);
    CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));

    // Allocate 0x4000-stride RW+NOACCESS and RO+NOACCESS guard regions.
    ctx.rw_region = VirtualAlloc(NULL, 2u * Z_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    ctx.ro_region = VirtualAlloc(NULL, 2u * Z_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK_CLEAN(ctx.rw_region != NULL && ctx.ro_region != NULL);

    BYTE *rw_base = (BYTE *)ctx.rw_region;
    BYTE *rw_guard = rw_base + Z_PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK_CLEAN(VirtualProtect(rw_guard, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    BYTE *ro_base = (BYTE *)ctx.ro_region;
    BYTE *ro_guard = ro_base + Z_PAGE_STRIDE;
    memcpy(ro_guard - sizeof(kRectsThree), kRectsThree, sizeof(kRectsThree));
    UINT ro_count_val = 3u;
    memcpy(ro_base, &ro_count_val, sizeof(ro_count_val));
    CHECK_CLEAN(VirtualProtect(ro_base, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK_CLEAN(VirtualProtect(ro_guard, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // 4. Rejected NtUserSetSystemContentRects inputs + exact preserved state.
    static const RECT kRectsFive[5] = {
        { 1, 2, 3, 4 },
        { 5, 6, 7, 8 },
        { 9, 10, 11, 12 },
        { 13, 14, 15, 16 },
        { 17, 18, 19, 20 }
    };

    // count == 0 (valid, NULL, PAGE_NOACCESS) -> FALSE, ERROR_INVALID_PARAMETER (87).
    SetLastError(0u);
    CHECK_CLEAN(pSet(0u, kRectsFive) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));

    SetLastError(0u);
    CHECK_CLEAN(pSet(0u, NULL) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));

    SetLastError(0u);
    CHECK_CLEAN(pSet(0u, (const RECT *)rw_guard) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));

    // count > 4 (5, 6, 0x80000000, 0xFFFFFFFF) -> FALSE, ERROR_INVALID_PARAMETER (87).
    static const UINT kBadCounts[] = { 5u, 6u, 0x80000000u, 0xFFFFFFFFu };
    for (size_t i = 0; i < sizeof(kBadCounts) / sizeof(kBadCounts[0]); ++i) {
        SetLastError(0u);
        CHECK_CLEAN(pSet(kBadCounts[i], kRectsFive) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));

        SetLastError(0u);
        CHECK_CLEAN(pSet(kBadCounts[i], NULL) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));

        SetLastError(0u);
        CHECK_CLEAN(pSet(kBadCounts[i], (const RECT *)rw_guard) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));
    }

    // rects == NULL for count = 1..4 -> FALSE, ERROR_INVALID_PARAMETER (87).
    for (UINT c = 1u; c <= 4u; ++c) {
        SetLastError(0u);
        CHECK_CLEAN(pSet(c, NULL) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));
    }

    // Native x64 misalignment (+1, +2, +3 mod 4) -> ExRaiseDatatypeMisalignment ->
    // SEH target 0x1d72e9 -> FALSE, ERROR_INVALID_PARAMETER (87), state preserved.
    for (size_t mis = 1u; mis <= 3u; ++mis) {
        memcpy(rw_base + mis, kRectsFour, sizeof(kRectsFour));
        for (UINT c = 1u; c <= 2u; ++c) {
            SetLastError(0u);
            CHECK_CLEAN(pSet(c, (const RECT *)(const void *)(rw_base + mis)) == 0);
            CHECK_CLEAN(GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));
        }
    }

    // PAGE_NOACCESS and high/kernel pointers -> SEH -> FALSE, ERROR_INVALID_PARAMETER (87).
    const RECT *bad_ptrs[] = {
        (const RECT *)(const void *)rw_guard,
        (const RECT *)(uintptr_t)0x7FFFFFFF0000ull,
        (const RECT *)(uintptr_t)0xFFFF800000000000ull,
        (const RECT *)(uintptr_t)0xFFFFFFFFFFFFFFF0ull
    };
    for (size_t i = 0; i < sizeof(bad_ptrs) / sizeof(bad_ptrs[0]); ++i) {
        SetLastError(0u);
        CHECK_CLEAN(pSet(1u, bad_ptrs[i]) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));

        SetLastError(0u);
        CHECK_CLEAN(pSet(4u, bad_ptrs[i]) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));
    }

    // Guard-page straddle (+4 bytes into PAGE_NOACCESS, 4-byte aligned) rejected for c = 1..4;
    // flush valid boundary (guard - c*16) succeeds for c = 1..4 (proves exact c*16 read).
    for (UINT c = 1u; c <= 4u; ++c) {
        const size_t bytes = (size_t)c * sizeof(RECT);
        BYTE *straddle = rw_guard - bytes + 4u;
        memcpy(straddle, kRectsFour, bytes - 4u);
        SetLastError(0u);
        CHECK_CLEAN(pSet(c, (const RECT *)(const void *)straddle) == 0);
        CHECK_CLEAN(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(verify_state(pGet, 2u, kRectsA));
    }
    for (UINT c = 1u; c <= 4u; ++c) {
        const size_t bytes = (size_t)c * sizeof(RECT);
        BYTE *flush_ptr = rw_guard - bytes;
        memcpy(flush_ptr, kRectsFour, bytes);
        const DWORD kFlushErr = 0x55AA0000u | c;
        SetLastError(kFlushErr);
        CHECK_CLEAN(pSet(c, (const RECT *)(const void *)flush_ptr) == 1);
        CHECK_CLEAN(GetLastError() == kFlushErr);
        CHECK_CLEAN(verify_state(pGet, c, kRectsFour));
    }

    // PAGE_READONLY source flush against PAGE_NOACCESS succeeds for c == 3
    // (proves ProbeForRead semantics), while c == 4 straddles into PAGE_NOACCESS and fails.
    SetLastError(0x778899AAu);
    CHECK_CLEAN(pSet(3u, (const RECT *)(const void *)(ro_guard - sizeof(kRectsThree))) == 1);
    CHECK_CLEAN(GetLastError() == 0x778899AAu);
    CHECK_CLEAN(verify_state(pGet, 3u, kRectsThree));

    SetLastError(0u);
    CHECK_CLEAN(pSet(4u, (const RECT *)(const void *)(ro_guard - sizeof(kRectsThree))) == 0);
    CHECK_CLEAN(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK_CLEAN(verify_state(pGet, 3u, kRectsThree));

    // 5. Rejected NtUserGetSystemContentRects inputs (retail 0x1d41b0; stored_count == 3).
    {
        RECT out[4];
        fill_canary_rects(out, 4);

        // count == NULL (with rects == NULL, valid out, PAGE_NOACCESS) -> ERROR_INVALID_PARAMETER.
        SetLastError(0u);
        CHECK_CLEAN(pGet(NULL, NULL) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0u);
        CHECK_CLEAN(pGet(NULL, out) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(check_canary_rects(out, 0u, 4u));

        SetLastError(0u);
        CHECK_CLEAN(pGet(NULL, (RECT *)(void *)rw_guard) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);

        // rects == NULL with bad count pointers -> SEH scope[0] -> ERROR_INVALID_PARAMETER (87).
        UINT *bad_cnt_ptrs[] = {
            (UINT *)(void *)rw_guard,
            (UINT *)(void *)ro_base,
            (UINT *)(void *)(rw_guard - 2u),
            (UINT *)(uintptr_t)0x7FFFFFFF0000ull,
            (UINT *)(uintptr_t)0xFFFF800000000000ull
        };
        for (size_t i = 0; i < sizeof(bad_cnt_ptrs) / sizeof(bad_cnt_ptrs[0]); ++i) {
            SetLastError(0u);
            CHECK_CLEAN(pGet(bad_cnt_ptrs[i], NULL) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        }

        // rects == NULL with flush writable count at rw_guard - 4 -> succeeds!
        UINT *flush_cnt = (UINT *)(void *)(rw_guard - 4u);
        *flush_cnt = 0x99887766u;
        SetLastError(0x44332211u);
        CHECK_CLEAN(pGet(flush_cnt, NULL) == 1 && *flush_cnt == 3u && GetLastError() == 0x44332211u);

        // rects != NULL with bad count pointers -> SEH scope[1]/scope[2] -> ERROR_INVALID_PARAMETER (87),
        // leaving out canary untouched (note: RO count faults on write at 0x1d4341 BEFORE memmove at 0x1d435a).
        for (size_t i = 0; i < sizeof(bad_cnt_ptrs) / sizeof(bad_cnt_ptrs[0]); ++i) {
            fill_canary_rects(out, 4);
            SetLastError(0u);
            CHECK_CLEAN(pGet(bad_cnt_ptrs[i], out) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK_CLEAN(check_canary_rects(out, 0u, 4u));
        }

        // rects != NULL with misaligned rects (+1, +2, +3) for both cap == 3 and cap == 1 (< 3):
        // ProbeForWrite(rects, cap*16, 4) runs BEFORE GetContentRects -> ERROR_INVALID_PARAMETER (87),
        // leaving *count unchanged and buffer bytes untouched.
        for (size_t mis = 1u; mis <= 3u; ++mis) {
            memset(rw_base, 0xA5, 96u);
            UINT cap = 3u;
            SetLastError(0u);
            CHECK_CLEAN(pGet(&cap, (RECT *)(void *)(rw_base + mis)) == 0);
            CHECK_CLEAN(GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK_CLEAN(cap == 3u);
            for (size_t b = 0; b < 96u; ++b) {
                CHECK_CLEAN(rw_base[b] == 0xA5);
            }

            cap = 1u;
            SetLastError(0u);
            CHECK_CLEAN(pGet(&cap, (RECT *)(void *)(rw_base + mis)) == 0);
            CHECK_CLEAN(GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK_CLEAN(cap == 1u);
            for (size_t b = 0; b < 96u; ++b) {
                CHECK_CLEAN(rw_base[b] == 0xA5);
            }
        }

        // rects != NULL with PAGE_READONLY, PAGE_NOACCESS, and kernel rects for cap == 3 and cap == 1:
        // ProbeForWrite fails BEFORE GetContentRects -> ERROR_INVALID_PARAMETER (87), *count unchanged.
        RECT *bad_out_ptrs[] = {
            (RECT *)(void *)ro_base,
            (RECT *)(void *)rw_guard,
            (RECT *)(uintptr_t)0x7FFFFFFF0000ull,
            (RECT *)(uintptr_t)0xFFFF800000000000ull
        };
        for (size_t i = 0; i < sizeof(bad_out_ptrs) / sizeof(bad_out_ptrs[0]); ++i) {
            UINT cap = 3u;
            SetLastError(0u);
            CHECK_CLEAN(pGet(&cap, bad_out_ptrs[i]) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK_CLEAN(cap == 3u);

            cap = 1u;
            SetLastError(0u);
            CHECK_CLEAN(pGet(&cap, bad_out_ptrs[i]) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK_CLEAN(cap == 1u);
        }

        // Guard-page boundaries for Get:
        // (a) flush writable boundary (rw_guard - 48) with cap == 3 succeeds.
        RECT *flush_out = (RECT *)(void *)(rw_guard - sizeof(kRectsThree));
        fill_canary_rects(flush_out, 3);
        UINT cap = 3u;
        SetLastError(0x66554433u);
        CHECK_CLEAN(pGet(&cap, flush_out) == 1 && cap == 3u && GetLastError() == 0x66554433u);
        for (UINT i = 0; i < 3u; ++i) {
            CHECK_CLEAN(rect_eq(&flush_out[i], &kRectsThree[i]));
        }

        // (b) straddling by 4 bytes (rw_guard - 44, 4-byte aligned) with cap == 3 fails; *count unchanged.
        cap = 3u;
        SetLastError(0u);
        CHECK_CLEAN(pGet(&cap, (RECT *)(void *)(rw_guard - sizeof(kRectsThree) + 4u)) == 0);
        CHECK_CLEAN(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(cap == 3u);

        // (c) over-capacity straddle: cap == 4 (> stored_count == 3) at rw_guard - 48
        //     (48 bytes writable, bytes 48..64 PAGE_NOACCESS) -> ProbeForWrite probes full
        //     cap*16 = 64 bytes -> fails with ERROR_INVALID_PARAMETER (87), *count stays 4.
        cap = 4u;
        SetLastError(0u);
        CHECK_CLEAN(pGet(&cap, flush_out) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(cap == 4u);

        // (d) huge cap (0x10000000u -> 4 GiB) -> ProbeForWrite fails, *count unchanged.
        cap = 0x10000000u;
        SetLastError(0u);
        CHECK_CLEAN(pGet(&cap, out) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK_CLEAN(cap == 0x10000000u);
    }

    // 6. Capability enforcement (retail 0x1d702e..0x1d70e0 CheckCapability(L"windowManagementSystem")):
    //    Impersonating a restricted token lacking Interactive/Administrators or an anonymous
    //    token must fail Set with ERROR_ACCESS_DENIED (5) BEFORE parameter validation,
    //    preserving stored rects while Get continues to succeed.
    {
        HANDLE primary = NULL;
        CHECK_CLEAN(pOpenProcessToken(GetCurrentProcess(), Z_TOKEN_ALL_ACCESS, &primary));
        track_handle(&ctx, primary);

        Z_SID_AND_ATTRIBUTES disable_sids[2];
        disable_sids[0].Sid = kSidInteractive;
        disable_sids[0].Attributes = 0;
        disable_sids[0].Pad = 0;
        disable_sids[1].Sid = kSidAdministrators;
        disable_sids[1].Attributes = 0;
        disable_sids[1].Pad = 0;

        HANDLE r_pri = NULL, r_imp = NULL;
        CHECK_CLEAN(pCreateRestrictedToken(primary, 0, 2, disable_sids, 0, NULL, 0, NULL, &r_pri));
        track_handle(&ctx, r_pri);
        CHECK_CLEAN(pDuplicateTokenEx(
            r_pri, Z_TOKEN_ALL_ACCESS, NULL, Z_SECURITY_IMPERSONATION, Z_TOKEN_IMPERSONATION, &r_imp));
        track_handle(&ctx, r_imp);

        static const RECT kRectsDenied[1] = {
            { 77, 88, 999, 888 }
        };

        CHECK_CLEAN(pSetThreadToken(NULL, r_imp));
        ctx.impersonating = 1;

        // Valid args rejected with ERROR_ACCESS_DENIED (5).
        SetLastError(0u);
        CHECK_CLEAN(pSet(1u, kRectsDenied) == 0 && GetLastError() == ERROR_ACCESS_DENIED);
        // Invalid count/NULL args still hit CheckCapability first -> ERROR_ACCESS_DENIED (5).
        SetLastError(0u);
        CHECK_CLEAN(pSet(0u, NULL) == 0 && GetLastError() == ERROR_ACCESS_DENIED);
        SetLastError(0u);
        CHECK_CLEAN(pSet(5u, NULL) == 0 && GetLastError() == ERROR_ACCESS_DENIED);
        // Get has no capability gate and still reads the preserved 3-rect state.
        CHECK_CLEAN(verify_state(pGet, 3u, kRectsThree));

        CHECK_CLEAN(pRevertToSelf());
        ctx.impersonating = 0;

        // Anonymous impersonation token -> CheckCapability fails -> ERROR_ACCESS_DENIED (5).
        CHECK_CLEAN(pImpersonateAnonymousToken(GetCurrentThread()));
        ctx.impersonating = 1;

        SetLastError(0u);
        CHECK_CLEAN(pSet(1u, kRectsDenied) == 0 && GetLastError() == ERROR_ACCESS_DENIED);
        SetLastError(0u);
        CHECK_CLEAN(pSet(5u, NULL) == 0 && GetLastError() == ERROR_ACCESS_DENIED);
        CHECK_CLEAN(verify_state(pGet, 3u, kRectsThree));

        CHECK_CLEAN(pRevertToSelf());
        ctx.impersonating = 0;

        // After RevertToSelf, Set succeeds again.
        SetLastError(0xCAFE0001u);
        CHECK_CLEAN(pSet(1u, kRectsDenied) == 1 && GetLastError() == 0xCAFE0001u);
        CHECK_CLEAN(verify_state(pGet, 1u, kRectsDenied));
    }

    // 7. Cross-thread session-wide state visibility (CContentRects singleton 0x19fd40).
    {
        WorkerArg warg;
        memset(&warg, 0, sizeof(warg));
        warg.pGet = pGet;
        warg.pSet = pSet;
        warg.expect_cnt = 1u;
        warg.expect_rects[0].left = 77;
        warg.expect_rects[0].top = 88;
        warg.expect_rects[0].right = 999;
        warg.expect_rects[0].bottom = 888;
        warg.write_cnt = 4u;
        warg.write_rects[0] = (RECT){ 0, 0, 800, 600 };
        warg.write_rects[1] = (RECT){ 800, 0, 1600, 600 };
        warg.write_rects[2] = (RECT){ 0, 600, 800, 1200 };
        warg.write_rects[3] = (RECT){ 800, 600, 1600, 1200 };

        HANDLE th = CreateThread(NULL, 0, worker_thread_proc, &warg, 0, NULL);
        CHECK_CLEAN(th != NULL);
        DWORD wr = WaitForSingleObject(th, 10000u);
        DWORD exit_code = 0xFFFFFFFFu;
        BOOL got_code = GetExitCodeThread(th, &exit_code);
        CloseHandle(th);
        CHECK_CLEAN(wr == WAIT_OBJECT_0 && got_code && exit_code == 0u);

        CHECK_CLEAN(verify_state(pGet, 4u, warg.write_rects));
    }

    // 8. Restore initial state (if present) and verify restoration.
    if (ctx.restore_init) {
        SetLastError(0x0000BEEFu);
        CHECK_CLEAN(pSet(ctx.init_cnt, ctx.init_rects) == 1 && GetLastError() == 0x0000BEEFu);
        ctx.restore_init = 0;
        CHECK_CLEAN(verify_state(pGet, ctx.init_cnt, ctx.init_rects));
    }

    cleanup_guest(&ctx);
    puts("PASS zero_rect398");
    return 0;
}
