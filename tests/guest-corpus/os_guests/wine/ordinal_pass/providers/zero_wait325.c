// Dynamic Win64 guest regression for shell32.dll!SHWaitOp_Operate (#648)
// unified with SHWaitForFileToOpen (#97) and SignalFileOpen (#103) in
// crates/win32-rt/src/misc/shell32/wine_open.rs.
//
// Corroborated retail evidence:
// - Windows 11 24H2 x64 shell32.dll (reference-_ih1j5zb): #648 forwards to
//   SHUNIMPL.#379, while CDesktopBrowser::_WndProcBS WM_USER+0x13 (0xe5d73)
//   locks SHAllocShared WAITOP packets via SHLockShared (SHCORE!#184), calls
//   SHWaitOp_OperateInternal (0x1af078), writes 32-bit hEvent to [pwo+0x0c],
//   and unlocks via SHUnlockShared (SHCORE!#186); SHWaitOp_Create (0x1677c8)
//   and SignalFileOpen (0x167690) confirm the exact 32-bit wire layout.
// - Windows XP SP3 (0xf5767) and Windows Server 2003 SP2 (0x699da) shell32.dll:
//   #648 _SHWaitOp_Operate@8 confirms ABI void WINAPI(HANDLE hMem, DWORD dwProcId)
//   and identical packet layout and WOPO_* option flags (1, 2, 4, 8).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

#ifndef ERROR_INVALID_FLAGS
#define ERROR_INVALID_FLAGS 1004u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif

#define GUARD_STRIDE        0x4000u
#define MAX_WAITOP_PAYLOAD  0x10018u

#define WOPO_NONE           0x0u
#define WOPO_CREATE         0x1u
#define WOPO_DEC            0x2u
#define WOPO_INC            0x4u
#define WOPO_SIGNAL         0x8u

typedef struct {
    DWORD cbSize;
    DWORD dwOptions;
    DWORD pNext;
    DWORD hEvent;
    DWORD iCount;
    BYTE  idl[4];
} TEST_WAITOP;

_Static_assert(sizeof(TEST_WAITOP) == 0x18, "WAITOP base size");
_Static_assert(offsetof(TEST_WAITOP, cbSize) == 0x00, "cbSize offset");
_Static_assert(offsetof(TEST_WAITOP, dwOptions) == 0x04, "dwOptions offset");
_Static_assert(offsetof(TEST_WAITOP, pNext) == 0x08, "pNext offset");
_Static_assert(offsetof(TEST_WAITOP, hEvent) == 0x0c, "hEvent offset");
_Static_assert(offsetof(TEST_WAITOP, iCount) == 0x10, "iCount offset");
_Static_assert(offsetof(TEST_WAITOP, idl) == 0x14, "idl offset");

typedef void   (WINAPI *fn_SHWaitOp_Operate)(HANDLE, DWORD);
typedef BOOL   (WINAPI *fn_SHWaitForFileToOpen)(const void *, DWORD, DWORD);
typedef BOOL   (WINAPI *fn_SignalFileOpen)(const void *);
typedef void  *(WINAPI *fn_SHSimpleIDListFromPath)(LPCWSTR);
typedef UINT   (WINAPI *fn_ILGetSize)(const void *);
typedef void   (WINAPI *fn_ILFree)(void *);

typedef HANDLE (WINAPI *fn_SHAllocShared)(const void *, DWORD, DWORD);
typedef void  *(WINAPI *fn_SHLockShared)(HANDLE, DWORD);
typedef BOOL   (WINAPI *fn_SHUnlockShared)(void *);
typedef BOOL   (WINAPI *fn_SHFreeShared)(HANDLE, DWORD);

static fn_SHWaitOp_Operate g_operate = NULL;
static fn_SHAllocShared    g_alloc_shared = NULL;
static fn_SHLockShared     g_lock_shared = NULL;
static fn_SHUnlockShared   g_unlock_shared = NULL;
static fn_SHFreeShared     g_free_shared = NULL;

static HANDLE make_waitop_packet(
    DWORD cb_override,
    BOOL use_cb_override,
    DWORD dw_options,
    DWORD sentinel_handle,
    const BYTE *pidl,
    UINT pidl_len,
    DWORD total_override,
    DWORD pid
) {
    DWORD default_total = 0x18u + pidl_len;
    DWORD total = total_override ? total_override : default_total;
    BYTE *buf = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, total);
    if (!buf) {
        return NULL;
    }
    if (total >= 4u) {
        DWORD cb = use_cb_override ? cb_override : default_total;
        memcpy(buf + 0x00, &cb, sizeof(cb));
    }
    if (total >= 8u) {
        memcpy(buf + 0x04, &dw_options, sizeof(dw_options));
    }
    if (total >= 16u) {
        memcpy(buf + 0x0c, &sentinel_handle, sizeof(sentinel_handle));
    }
    if (pidl != NULL && pidl_len > 0u && 0x14u + pidl_len <= total) {
        memcpy(buf + 0x14, pidl, pidl_len);
    }
    HANDLE h = g_alloc_shared(buf, total, pid);
    HeapFree(GetProcessHeap(), 0, buf);
    return h;
}

static DWORD read_waitop_handle(HANDLE h, DWORD pid) {
    BYTE *p = (BYTE *)g_lock_shared(h, pid);
    if (!p) {
        return 0xFFFFFFFFu;
    }
    DWORD val = 0;
    memcpy(&val, p + 0x0c, sizeof(val));
    g_unlock_shared(p);
    return val;
}

typedef struct {
    const BYTE *pidl;
    UINT        pidl_len;
    DWORD       pid;
    DWORD       out_handle;
} SIGNAL_WORKER_CTX;

static DWORD WINAPI signal_worker(LPVOID arg) {
    SIGNAL_WORKER_CTX *ctx = (SIGNAL_WORKER_CTX *)arg;
    HANDLE pkt = make_waitop_packet(
        0u, FALSE, WOPO_SIGNAL, 0u, ctx->pidl, ctx->pidl_len, 0u, ctx->pid);
    if (!pkt) {
        return 1;
    }
    g_operate(pkt, ctx->pid);
    ctx->out_handle = read_waitop_handle(pkt, ctx->pid);
    if (!g_free_shared(pkt, ctx->pid)) {
        return 2;
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    CHECK(shell32 != NULL && shlwapi != NULL);
    CHECK(is_port_builtin(shell32) && is_port_builtin(shlwapi));

    BIND(shell32, fn_SHWaitOp_Operate, SHWaitOp_Operate);
    void *ord648 = (void *)GetProcAddress(shell32, MAKEINTRESOURCEA(648));
    CHECK(ord648 == (void *)p_SHWaitOp_Operate);

    fn_SHWaitForFileToOpen p_wait =
        (fn_SHWaitForFileToOpen)(void *)GetProcAddress(shell32, MAKEINTRESOURCEA(97));
    BIND(shell32, fn_SignalFileOpen, SignalFileOpen);
    void *ord103 = (void *)GetProcAddress(shell32, MAKEINTRESOURCEA(103));
    CHECK(p_wait != NULL && ord103 == (void *)p_SignalFileOpen);

    BIND(shell32, fn_SHSimpleIDListFromPath, SHSimpleIDListFromPath);
    BIND(shell32, fn_ILGetSize, ILGetSize);
    BIND(shell32, fn_ILFree, ILFree);

    BIND(shlwapi, fn_SHAllocShared, SHAllocShared);
    BIND(shlwapi, fn_SHLockShared, SHLockShared);
    BIND(shlwapi, fn_SHUnlockShared, SHUnlockShared);
    BIND(shlwapi, fn_SHFreeShared, SHFreeShared);

    g_operate = p_SHWaitOp_Operate;
    g_alloc_shared = p_SHAllocShared;
    g_lock_shared = p_SHLockShared;
    g_unlock_shared = p_SHUnlockShared;
    g_free_shared = p_SHFreeShared;

    DWORD pid = GetCurrentProcessId();
    CHECK(pid != 0u);

    BYTE *pidl_a = (BYTE *)p_SHSimpleIDListFromPath(L"Q:\\Wait325\\Alpha.bin");
    BYTE *pidl_a_ci = (BYTE *)p_SHSimpleIDListFromPath(L"q:\\wait325\\ALPHA.BIN");
    BYTE *pidl_b = (BYTE *)p_SHSimpleIDListFromPath(L"Q:\\Wait325\\Beta.bin");
    BYTE *pidl_c = (BYTE *)p_SHSimpleIDListFromPath(L"Q:\\Wait325\\Gamma.bin");
    CHECK(pidl_a && pidl_a_ci && pidl_b && pidl_c);
    UINT len_a = p_ILGetSize(pidl_a);
    UINT len_a_ci = p_ILGetSize(pidl_a_ci);
    UINT len_b = p_ILGetSize(pidl_b);
    UINT len_c = p_ILGetSize(pidl_c);
    CHECK(len_a >= 16u && len_a_ci >= 16u && len_b >= 16u && len_c >= 16u);

    // 1. Positive: WOPO_CREATE | WOPO_INC creates a real auto-reset guest event (ref_count = 1).
    HANDLE p_create = make_waitop_packet(
        0u, FALSE, WOPO_CREATE | WOPO_INC, 0xDEADBEEFu, pidl_a, len_a, 0u, pid);
    CHECK(p_create != NULL);
    p_SHWaitOp_Operate(p_create, pid);
    DWORD h1_raw = read_waitop_handle(p_create, pid);
    CHECK(h1_raw != 0u && h1_raw != 0xDEADBEEFu);
    CHECK(p_SHFreeShared(p_create, pid) == TRUE);

    HANDLE h1 = (HANDLE)(uintptr_t)h1_raw;
    CHECK(WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);

    // 2. Positive: WOPO_INC with case-varied PIDL returns the same handle (no leak) and ref_count = 2.
    HANDLE p_inc = make_waitop_packet(
        0u, FALSE, WOPO_INC, 0u, pidl_a_ci, len_a_ci, 0u, pid);
    CHECK(p_inc != NULL);
    p_SHWaitOp_Operate(p_inc, pid);
    CHECK(read_waitop_handle(p_inc, pid) == h1_raw);
    CHECK(p_SHFreeShared(p_inc, pid) == TRUE);

    // 3. Positive: SignalFileOpen signals the unified auto-reset guest event.
    CHECK(p_SignalFileOpen(pidl_b) == FALSE);
    CHECK(p_SignalFileOpen(pidl_a_ci) == TRUE);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);

    // 4. Positive: Cross-thread WOPO_SIGNAL wakes SHWaitForFileToOpen(WAIT) and keeps entry alive.
    SIGNAL_WORKER_CTX ctx;
    ctx.pidl = pidl_a_ci;
    ctx.pidl_len = len_a_ci;
    ctx.pid = pid;
    ctx.out_handle = 0u;
    HANDLE th = CreateThread(NULL, 0, signal_worker, &ctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(p_wait(pidl_a, WOPO_INC, 5000u) == TRUE);
    CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
    DWORD th_exit = 99u;
    CHECK(GetExitCodeThread(th, &th_exit) && th_exit == 0u);
    CHECK(CloseHandle(th));
    CHECK(ctx.out_handle == h1_raw);

    // 5. Positive: WOPO_DEC refcount 2 -> 1 keeps handle; 1 -> 0 unlinks, closes h1, writes 0.
    HANDLE p_dec1 = make_waitop_packet(0u, FALSE, WOPO_DEC, 0u, pidl_a, len_a, 0u, pid);
    CHECK(p_dec1 != NULL);
    p_SHWaitOp_Operate(p_dec1, pid);
    CHECK(read_waitop_handle(p_dec1, pid) == h1_raw);
    CHECK(p_SHFreeShared(p_dec1, pid) == TRUE);

    HANDLE p_dec2 = make_waitop_packet(
        0u, FALSE, WOPO_DEC, 0xCAFEBABEu, pidl_a_ci, len_a_ci, 0u, pid);
    CHECK(p_dec2 != NULL);
    p_SHWaitOp_Operate(p_dec2, pid);
    CHECK(read_waitop_handle(p_dec2, pid) == 0u);
    CHECK(p_SHFreeShared(p_dec2, pid) == TRUE);

    CHECK(WaitForSingleObject(h1, 0) == WAIT_FAILED);
    CHECK(p_SignalFileOpen(pidl_a) == FALSE);

    // 6. Positive: WOPO_CREATE alone (ref_count = 0) + DuplicateHandle + WOPO_SIGNAL
    //    signals underlying event, closes table handle, and writes 0.
    HANDLE p_c0 = make_waitop_packet(0u, FALSE, WOPO_CREATE, 0u, pidl_b, len_b, 0u, pid);
    CHECK(p_c0 != NULL);
    p_SHWaitOp_Operate(p_c0, pid);
    DWORD hb_raw = read_waitop_handle(p_c0, pid);
    CHECK(hb_raw != 0u);
    CHECK(p_SHFreeShared(p_c0, pid) == TRUE);

    HANDLE hb = (HANDLE)(uintptr_t)hb_raw;
    HANDLE hdup = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), hb, GetCurrentProcess(), &hdup, 0, FALSE, DUPLICATE_SAME_ACCESS));
    HANDLE p_s0 = make_waitop_packet(
        0u, FALSE, WOPO_SIGNAL, 0x12345678u, pidl_b, len_b, 0u, pid);
    CHECK(p_s0 != NULL);
    p_SHWaitOp_Operate(p_s0, pid);
    CHECK(read_waitop_handle(p_s0, pid) == 0u);
    CHECK(p_SHFreeShared(p_s0, pid) == TRUE);

    CHECK(WaitForSingleObject(hb, 0) == WAIT_FAILED);
    CHECK(WaitForSingleObject(hdup, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(hdup));

    // 7. Positive: Reverse interop (SHWaitForFileToOpen ADD -> SHWaitOp_Operate INC ->
    //    guest SetEvent -> SHWaitForFileToOpen WAIT|REMOVE closes handle).
    CHECK(p_wait(pidl_c, WOPO_CREATE, 0u) == TRUE);
    HANDLE p_get = make_waitop_packet(0u, FALSE, WOPO_INC, 0u, pidl_c, len_c, 0u, pid);
    CHECK(p_get != NULL);
    p_SHWaitOp_Operate(p_get, pid);
    DWORD hc_raw = read_waitop_handle(p_get, pid);
    CHECK(hc_raw != 0u);
    CHECK(p_SHFreeShared(p_get, pid) == TRUE);

    HANDLE hc = (HANDLE)(uintptr_t)hc_raw;
    CHECK(SetEvent(hc));
    CHECK(p_wait(pidl_c, WOPO_INC | WOPO_DEC, 0u) == TRUE);
    CHECK(WaitForSingleObject(hc, 0) == WAIT_FAILED);

    // 8. Positive: Premature guest CloseHandle + handle reuse safety.
    HANDLE p_reuse = make_waitop_packet(
        0u, FALSE, WOPO_CREATE | WOPO_INC, 0u, pidl_b, len_b, 0u, pid);
    CHECK(p_reuse != NULL);
    p_SHWaitOp_Operate(p_reuse, pid);
    DWORD h_stolen_raw = read_waitop_handle(p_reuse, pid);
    CHECK(h_stolen_raw != 0u);
    CHECK(p_SHFreeShared(p_reuse, pid) == TRUE);
    CHECK(CloseHandle((HANDLE)(uintptr_t)h_stolen_raw));

    HANDLE unrelated = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(unrelated != NULL);
    CHECK(p_SignalFileOpen(pidl_b) == TRUE);
    CHECK(WaitForSingleObject(unrelated, 0) == WAIT_TIMEOUT);

    HANDLE p_refresh = make_waitop_packet(0u, FALSE, WOPO_CREATE, 0u, pidl_b, len_b, 0u, pid);
    CHECK(p_refresh != NULL);
    p_SHWaitOp_Operate(p_refresh, pid);
    DWORD h_fresh_raw = read_waitop_handle(p_refresh, pid);
    CHECK(h_fresh_raw != 0u && (HANDLE)(uintptr_t)h_fresh_raw != unrelated);
    CHECK(p_SHFreeShared(p_refresh, pid) == TRUE);

    HANDLE p_rel = make_waitop_packet(0u, FALSE, WOPO_DEC, 0u, pidl_b, len_b, 0u, pid);
    CHECK(p_rel != NULL);
    p_SHWaitOp_Operate(p_rel, pid);
    CHECK(read_waitop_handle(p_rel, pid) == 0u);
    CHECK(p_SHFreeShared(p_rel, pid) == TRUE);

    CHECK(WaitForSingleObject(unrelated, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(unrelated));

    // 9. Negative: NULL handle, raw pointer, non-section handle, raw/exec mapping, wrong PID, freed handle.
    SetLastError(0);
    p_SHWaitOp_Operate(NULL, pid);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    BYTE fake_buf[0x40];
    memset(fake_buf, 0, sizeof(fake_buf));
    DWORD fake_cb = 0x40u, fake_opt = WOPO_CREATE, fake_sent = 0xA5A55A5Au;
    memcpy(fake_buf + 0x00, &fake_cb, 4);
    memcpy(fake_buf + 0x04, &fake_opt, 4);
    memcpy(fake_buf + 0x0c, &fake_sent, 4);
    SetLastError(0);
    p_SHWaitOp_Operate((HANDLE)fake_buf, pid);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    DWORD fake_after = 0;
    memcpy(&fake_after, fake_buf + 0x0c, 4);
    CHECK(fake_after == 0xA5A55A5Au);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    SetLastError(0);
    p_SHWaitOp_Operate(ev, pid);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(ev));

    HANDLE raw_map = CreateFileMappingW(
        INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 0x100, NULL);
    CHECK(raw_map != NULL);
    SetLastError(0);
    p_SHWaitOp_Operate(raw_map, pid);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(CloseHandle(raw_map));

    HANDLE exec_map = CreateFileMappingW(
        INVALID_HANDLE_VALUE, NULL, PAGE_EXECUTE_READWRITE, 0, 0x100, NULL);
    CHECK(exec_map != NULL);
    SetLastError(0);
    p_SHWaitOp_Operate(exec_map, pid);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(exec_map));

    HANDLE p_pid = make_waitop_packet(
        0u, FALSE, WOPO_CREATE, 0x11112222u, pidl_a, len_a, 0u, pid);
    CHECK(p_pid != NULL);
    SetLastError(0);
    p_SHWaitOp_Operate(p_pid, 0u);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(read_waitop_handle(p_pid, pid) == 0x11112222u);
    SetLastError(0);
    p_SHWaitOp_Operate(p_pid, pid ^ 0x5555u);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(read_waitop_handle(p_pid, pid) == 0x11112222u);
    CHECK(p_SHFreeShared(p_pid, pid) == TRUE);

    SetLastError(0);
    p_SHWaitOp_Operate(p_pid, pid);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    // 10. Negative: undersized, oversized, bad cbSize, invalid flags, malformed/empty PIDL, missing lookups.
    BYTE tiny[16];
    memset(tiny, 0, sizeof(tiny));
    HANDLE h_tiny = p_SHAllocShared(tiny, sizeof(tiny), pid);
    CHECK(h_tiny != NULL);
    SetLastError(0);
    p_SHWaitOp_Operate(h_tiny, pid);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(p_SHFreeShared(h_tiny, pid) == TRUE);

    HANDLE h_huge = p_SHAllocShared(NULL, MAX_WAITOP_PAYLOAD + 4u, pid);
    CHECK(h_huge != NULL);
    SetLastError(0);
    p_SHWaitOp_Operate(h_huge, pid);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(p_SHFreeShared(h_huge, pid) == TRUE);

    HANDLE h_cb0 = make_waitop_packet(0u, TRUE, WOPO_CREATE, 0x33334444u, pidl_a, len_a, 0u, pid);
    HANDLE h_cb_over = make_waitop_packet(
        0x18u + len_a + 4u, TRUE, WOPO_CREATE, 0x33334444u, pidl_a, len_a, 0u, pid);
    HANDLE h_bad_flag = make_waitop_packet(
        0u, FALSE, 0x80u, 0x33334444u, pidl_a, len_a, 0u, pid);
    static const BYTE bad_cb1[4] = { 1, 0, 0, 0 };
    HANDLE h_cb1 = make_waitop_packet(
        0u, FALSE, WOPO_CREATE, 0x33334444u, bad_cb1, sizeof(bad_cb1), 0u, pid);
    static const BYTE bad_unterm[6] = { 6, 0, 0xAA, 0xBB, 0xCC, 0xDD };
    HANDLE h_unterm = make_waitop_packet(
        0x14u + sizeof(bad_unterm), TRUE, WOPO_CREATE, 0x33334444u,
        bad_unterm, sizeof(bad_unterm), 0x14u + sizeof(bad_unterm), pid);
    CHECK(h_cb0 && h_cb_over && h_bad_flag && h_cb1 && h_unterm);

    SetLastError(0);
    p_SHWaitOp_Operate(h_cb0, pid);
    CHECK(GetLastError() == ERROR_INVALID_DATA && read_waitop_handle(h_cb0, pid) == 0x33334444u);
    SetLastError(0);
    p_SHWaitOp_Operate(h_cb_over, pid);
    CHECK(GetLastError() == ERROR_INVALID_DATA && read_waitop_handle(h_cb_over, pid) == 0x33334444u);
    SetLastError(0);
    p_SHWaitOp_Operate(h_bad_flag, pid);
    CHECK(GetLastError() == ERROR_INVALID_FLAGS && read_waitop_handle(h_bad_flag, pid) == 0x33334444u);
    SetLastError(0);
    p_SHWaitOp_Operate(h_cb1, pid);
    CHECK(GetLastError() == ERROR_INVALID_DATA && read_waitop_handle(h_cb1, pid) == 0x33334444u);
    SetLastError(0);
    p_SHWaitOp_Operate(h_unterm, pid);
    CHECK(GetLastError() == ERROR_INVALID_DATA && read_waitop_handle(h_unterm, pid) == 0x33334444u);

    CHECK(p_SHFreeShared(h_cb0, pid) == TRUE);
    CHECK(p_SHFreeShared(h_cb_over, pid) == TRUE);
    CHECK(p_SHFreeShared(h_bad_flag, pid) == TRUE);
    CHECK(p_SHFreeShared(h_cb1, pid) == TRUE);
    CHECK(p_SHFreeShared(h_unterm, pid) == TRUE);

    // Empty PIDL (SHWaitOp_Create(opts, NULL, pid) shape) clears hEvent to 0.
    HANDLE h_empty = make_waitop_packet(0u, FALSE, WOPO_CREATE, 0xBEEFCAFEu, NULL, 0u, 0u, pid);
    CHECK(h_empty != NULL);
    SetLastError(0);
    p_SHWaitOp_Operate(h_empty, pid);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && read_waitop_handle(h_empty, pid) == 0u);
    CHECK(p_SHFreeShared(h_empty, pid) == TRUE);

    // Valid lookups on missing entry overwrite sentinel with 0 and create nothing.
    DWORD missing_opts[4] = { WOPO_NONE, WOPO_DEC, WOPO_INC, WOPO_SIGNAL };
    for (int i = 0; i < 4; i++) {
        HANDLE hm = make_waitop_packet(
            0u, FALSE, missing_opts[i], 0xDEAD0001u, pidl_a, len_a, 0u, pid);
        CHECK(hm != NULL);
        p_SHWaitOp_Operate(hm, pid);
        CHECK(read_waitop_handle(hm, pid) == 0u);
        CHECK(p_SHFreeShared(hm, pid) == TRUE);
    }

    // 11. 16 KiB (0x4000) guard-page boundaries: exact abutment vs 1-byte straddle.
    BYTE *guard_region = (BYTE *)VirtualAlloc(
        NULL, GUARD_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_region != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_region + GUARD_STRIDE, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *boundary = guard_region + GUARD_STRIDE;

    // Exact PIDL abutment at boundary succeeds for SHWaitForFileToOpen & SignalFileOpen.
    BYTE *exact_pidl = boundary - len_a;
    memcpy(exact_pidl, pidl_a, len_a);
    CHECK(p_wait(exact_pidl, WOPO_CREATE, 0u) == TRUE);
    CHECK(p_SignalFileOpen(exact_pidl) == TRUE);
    CHECK(p_wait(exact_pidl, WOPO_INC | WOPO_DEC, 0u) == TRUE);

    // 1-byte PIDL straddle and guard page base fail cleanly without faulting.
    BYTE *straddle_pidl = boundary - (len_a - 1u);
    memcpy(straddle_pidl, pidl_a, len_a - 1u);
    SetLastError(0);
    CHECK(p_wait(straddle_pidl, WOPO_CREATE, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(p_SignalFileOpen(straddle_pidl) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(p_wait(boundary, WOPO_CREATE, 0u) == FALSE);
    CHECK(p_SignalFileOpen(boundary) == FALSE);

    // Passing guard page address as hMem to SHWaitOp_Operate fails cleanly without faulting.
    SetLastError(0);
    p_SHWaitOp_Operate((HANDLE)boundary, pid);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    // Exact WAITOP source buffer abutment vs 1-byte straddle into SHAllocShared -> SHWaitOp_Operate.
    DWORD pkt_len = 0x18u + len_a;
    BYTE *exact_pkt = boundary - pkt_len;
    memset(exact_pkt, 0, pkt_len);
    DWORD opt_ci = WOPO_CREATE | WOPO_INC;
    memcpy(exact_pkt + 0x00, &pkt_len, 4);
    memcpy(exact_pkt + 0x04, &opt_ci, 4);
    memcpy(exact_pkt + 0x14, pidl_a, len_a);
    HANDLE h_abut = p_SHAllocShared(exact_pkt, pkt_len, pid);
    CHECK(h_abut != NULL);
    p_SHWaitOp_Operate(h_abut, pid);
    DWORD h_abut_ev = read_waitop_handle(h_abut, pid);
    CHECK(h_abut_ev != 0u);
    CHECK(p_SHFreeShared(h_abut, pid) == TRUE);

    BYTE *straddle_pkt = boundary - (pkt_len - 1u);
    memmove(straddle_pkt, exact_pkt, pkt_len - 1u);
    CHECK(p_SHAllocShared(straddle_pkt, pkt_len, pid) == NULL);

    HANDLE h_abut_dec = make_waitop_packet(0u, FALSE, WOPO_DEC, 0u, pidl_a, len_a, 0u, pid);
    CHECK(h_abut_dec != NULL);
    p_SHWaitOp_Operate(h_abut_dec, pid);
    CHECK(read_waitop_handle(h_abut_dec, pid) == 0u);
    CHECK(p_SHFreeShared(h_abut_dec, pid) == TRUE);
    CHECK(WaitForSingleObject((HANDLE)(uintptr_t)h_abut_ev, 0) == WAIT_FAILED);

    // Shared packets at 0x3ffc (section = 0x4000) and 0x4000 (section = 0x4004, crossing 16 KiB).
    DWORD boundary_sizes[2] = { GUARD_STRIDE - 4u, GUARD_STRIDE };
    for (int i = 0; i < 2; i++) {
        HANDLE hp = make_waitop_packet(
            boundary_sizes[i], TRUE, WOPO_CREATE | WOPO_INC, 0u,
            pidl_c, len_c, boundary_sizes[i], pid);
        CHECK(hp != NULL);
        p_SHWaitOp_Operate(hp, pid);
        DWORD he = read_waitop_handle(hp, pid);
        CHECK(he != 0u);
        CHECK(p_SHFreeShared(hp, pid) == TRUE);

        HANDLE hd = make_waitop_packet(0u, FALSE, WOPO_DEC, 0u, pidl_c, len_c, 0u, pid);
        CHECK(hd != NULL);
        p_SHWaitOp_Operate(hd, pid);
        CHECK(read_waitop_handle(hd, pid) == 0u);
        CHECK(p_SHFreeShared(hd, pid) == TRUE);
        CHECK(WaitForSingleObject((HANDLE)(uintptr_t)he, 0) == WAIT_FAILED);
    }

    CHECK(VirtualFree(guard_region, 0, MEM_RELEASE));

    p_ILFree(pidl_c);
    p_ILFree(pidl_b);
    p_ILFree(pidl_a_ci);
    p_ILFree(pidl_a);

    CHECK(FreeLibrary(shlwapi));
    CHECK(FreeLibrary(shell32));

    puts("PASS zero_wait325");
    return 0;
}
