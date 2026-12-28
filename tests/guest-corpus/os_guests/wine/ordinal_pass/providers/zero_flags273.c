// Dynamic Win64 guest test for verified guest-local imm32.dll export:
//   CtfImmGetTMAEFlags (ord #26, RVA 0x60b0)
// Cross-checks:
//   - default zero flags and LastError preservation
//   - negative check: CtfImmSetAppCompatFlags (g_aimm_compat_flags) does NOT affect CtfImmGetTMAEFlags
//   - ImmDisableLegacyIME -> TF_TMF_IMMERSIVEMODE (0x40000000), thread isolation, and late-call failure
//   - real msctf consumer: ITfThreadMgrEx::ActivateEx / GetActiveFlags + TF_GetThreadFlags
//   - MTA + CtfImmTIMActivate -> TF_TMAE_COMLESS (0x00000008), contrasted with pre-activation,
//     CtfImmSetCiceroStartInThread alone, disabled TSF, and STA + CtfImmTIMActivate
//   - registry producer: HKLM\SOFTWARE\Microsoft\CTF\Compatibility\<exe_leaf> "Compatibility"
//     (REG_DWORD bit 0x4 -> TF_TMAE_COMLESS, rejecting non-DWORD and bit-0x4-clear values)
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define TF_TMAE_SECUREMODE            0x00000002u
#define TF_TMAE_COMLESS               0x00000008u
#define TF_TMF_IMMERSIVEMODE          0x40000000u
#define TF_TMF_ACTIVATED              0x80000000u
#define TF_TFLAG_IMMERSIVEMODE        0x00000004u

#define COINIT_MULTITHREADED_VAL      0x0u
#define COINIT_APARTMENTTHREADED_VAL  0x2u

typedef DWORD   (WINAPI *fn_CtfImmGetTMAEFlags)(void);
typedef VOID    (WINAPI *fn_CtfImmSetAppCompatFlags)(DWORD);
typedef VOID    (WINAPI *fn_CtfImmSetCiceroStartInThread)(BOOL);
typedef HRESULT (WINAPI *fn_CtfImmTIMActivate)(HKL);
typedef HRESULT (WINAPI *fn_CtfImmLastEnabledWndDestroy)(BOOL);
typedef BOOL    (WINAPI *fn_ImmDisableLegacyIME)(void);
typedef BOOL    (WINAPI *fn_ImmDisableTextFrameService)(DWORD);
typedef HRESULT (WINAPI *fn_TF_CreateThreadMgr)(void **);
typedef BOOL    (WINAPI *fn_TF_GetThreadFlags)(DWORD, LPDWORD, LPDWORD, LPDWORD);
typedef HRESULT (WINAPI *fn_CoInitializeEx)(LPVOID, DWORD);
typedef VOID    (WINAPI *fn_CoUninitialize)(void);
typedef HWND    (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Activate)(void *, DWORD *);
    HRESULT (WINAPI *Deactivate)(void *);
    HRESULT (WINAPI *CreateDocumentMgr)(void *, void **);
    HRESULT (WINAPI *EnumDocumentMgrs)(void *, void **);
    HRESULT (WINAPI *GetFocus)(void *, void **);
    HRESULT (WINAPI *SetFocus)(void *, void *);
    HRESULT (WINAPI *AssociateFocus)(void *, HWND, void *, void **);
    HRESULT (WINAPI *IsThreadFocus)(void *, BOOL *);
    HRESULT (WINAPI *GetFunctionProvider)(void *, const void *, void **);
    HRESULT (WINAPI *EnumFunctionProviders)(void *, void **);
    HRESULT (WINAPI *GetGlobalCompartment)(void *, void **);
    HRESULT (WINAPI *ActivateEx)(void *, DWORD *, DWORD);
    HRESULT (WINAPI *GetActiveFlags)(void *, DWORD *);
} TfThreadMgrExVtbl;
_Static_assert(sizeof(TfThreadMgrExVtbl) == 16 * sizeof(void *), "ITfThreadMgrEx vtable size");

typedef struct {
    fn_CtfImmGetTMAEFlags pCtfImmGetTMAEFlags;
    fn_CtfImmSetCiceroStartInThread pCtfImmSetCiceroStartInThread;
    fn_CtfImmTIMActivate pCtfImmTIMActivate;
    fn_CtfImmLastEnabledWndDestroy pCtfImmLastEnabledWndDestroy;
    fn_ImmDisableLegacyIME pImmDisableLegacyIME;
    fn_ImmDisableTextFrameService pImmDisableTextFrameService;
    fn_TF_CreateThreadMgr pTF_CreateThreadMgr;
    fn_TF_CreateThreadMgr pTF_GetThreadMgr;
    fn_TF_GetThreadFlags pTF_GetThreadFlags;
    fn_CoInitializeEx pCoInitializeEx;
    fn_CoUninitialize pCoUninitialize;
    fn_CreateWindowExW pCreateWindowExW;
    fn_DestroyWindow pDestroyWindow;
    int ok;
} THREAD_CTX;

static DWORD WINAPI legacy_and_consumer_thread(LPVOID param) {
    THREAD_CTX *c = (THREAD_CTX *)param;

    SetLastError(0x12345678u);
    if (c->pCtfImmGetTMAEFlags() != 0u) return 1;
    if (GetLastError() != 0x12345678u) return 2;

    if (!c->pImmDisableLegacyIME()) return 3;
    DWORD flags = c->pCtfImmGetTMAEFlags();
    if (flags != TF_TMF_IMMERSIVEMODE) return 4;
    if (GetLastError() != 0x12345678u) return 5;

    void *tm = NULL;
    if (c->pTF_CreateThreadMgr(&tm) != S_OK || tm == NULL) return 6;
    const TfThreadMgrExVtbl *vt = *(const TfThreadMgrExVtbl *const *)tm;

    DWORD cid = 0;
    if (vt->ActivateEx(tm, &cid, flags) != S_OK) {
        vt->Release(tm);
        return 7;
    }
    DWORD active = 0;
    if (vt->GetActiveFlags(tm, &active) != S_OK || active != (TF_TMF_IMMERSIVEMODE | TF_TMF_ACTIVATED)) {
        vt->Deactivate(tm);
        vt->Release(tm);
        return 8;
    }
    DWORD f1 = 0;
    if (!c->pTF_GetThreadFlags(GetCurrentThreadId(), &f1, NULL, NULL) || (f1 & TF_TFLAG_IMMERSIVEMODE) == 0u) {
        vt->Deactivate(tm);
        vt->Release(tm);
        return 9;
    }

    // ImmDisableLegacyIME precedence survives subsequent CtfImmTIMActivate.
    if (c->pCtfImmTIMActivate((HKL)(ULONG_PTR)0x04090409u) != S_OK) {
        vt->Deactivate(tm);
        vt->Release(tm);
        return 10;
    }
    if (c->pCtfImmGetTMAEFlags() != TF_TMF_IMMERSIVEMODE) {
        c->pCtfImmLastEnabledWndDestroy(FALSE);
        vt->Deactivate(tm);
        vt->Release(tm);
        return 11;
    }

    c->pCtfImmLastEnabledWndDestroy(FALSE);
    vt->Deactivate(tm);
    vt->Release(tm);
    c->ok = 1;
    return 0;
}

static DWORD WINAPI late_legacy_window_thread(LPVOID param) {
    THREAD_CTX *c = (THREAD_CTX *)param;
    if (c->pCtfImmGetTMAEFlags() != 0u) return 1;

    HWND hwnd = c->pCreateWindowExW(0, L"Static", L"", WS_POPUP, 0, 0, 16, 16, NULL, NULL, NULL, NULL);
    if (hwnd == NULL) return 2;
    if (c->pImmDisableLegacyIME()) {
        c->pDestroyWindow(hwnd);
        return 3;
    }
    if (c->pCtfImmGetTMAEFlags() != 0u) {
        c->pDestroyWindow(hwnd);
        return 4;
    }
    c->pDestroyWindow(hwnd);
    c->ok = 1;
    return 0;
}

static DWORD WINAPI mta_comless_thread(LPVOID param) {
    THREAD_CTX *c = (THREAD_CTX *)param;
    if (c->pCoInitializeEx(NULL, COINIT_MULTITHREADED_VAL) != S_OK) return 1;

    // Before TSF activation on MTA, COM-less flag is not yet latched.
    if (c->pCtfImmGetTMAEFlags() != 0u) {
        c->pCoUninitialize();
        return 2;
    }
    // CtfImmSetCiceroStartInThread alone does not latch COM-less mode.
    c->pCtfImmSetCiceroStartInThread(TRUE);
    if (c->pCtfImmGetTMAEFlags() != 0u) {
        c->pCtfImmSetCiceroStartInThread(FALSE);
        c->pCoUninitialize();
        return 3;
    }
    c->pCtfImmSetCiceroStartInThread(FALSE);

    // Activating TSF on an MTA thread latches TF_TMAE_COMLESS; deactivating clears it.
    if (c->pCtfImmTIMActivate((HKL)(ULONG_PTR)0x04090409u) != S_OK) {
        c->pCoUninitialize();
        return 4;
    }
    if (c->pCtfImmGetTMAEFlags() != TF_TMAE_COMLESS) {
        c->pCtfImmLastEnabledWndDestroy(FALSE);
        c->pCoUninitialize();
        return 5;
    }
    void *tm = NULL;
    if (c->pTF_GetThreadMgr(&tm) != S_OK || !tm) return 10;
    const TfThreadMgrExVtbl *vt = *(const TfThreadMgrExVtbl *const *)tm;
    DWORD active = 0;
    if (vt->GetActiveFlags(tm, &active) != S_OK ||
        active != (TF_TMF_ACTIVATED | TF_TMAE_COMLESS)) return 11;
    vt->Release(tm);
    if (c->pCtfImmLastEnabledWndDestroy(TRUE) != S_OK ||
        c->pCtfImmLastEnabledWndDestroy(FALSE) != S_OK ||
        c->pCtfImmGetTMAEFlags() != TF_TMAE_COMLESS) return 12;
    if (c->pCtfImmLastEnabledWndDestroy(FALSE) != S_OK || c->pCtfImmGetTMAEFlags() != 0u) {
        c->pCoUninitialize();
        return 6;
    }
    if (c->pTF_GetThreadMgr(&tm) != S_OK || tm) return 13;

    // Combined with ImmDisableLegacyIME yields both TF_TMF_IMMERSIVEMODE and TF_TMAE_COMLESS.
    if (!c->pImmDisableLegacyIME() || c->pCtfImmGetTMAEFlags() != TF_TMF_IMMERSIVEMODE) {
        c->pCoUninitialize();
        return 7;
    }
    if (c->pCtfImmTIMActivate((HKL)(ULONG_PTR)0x04090409u) != S_OK) {
        c->pCoUninitialize();
        return 8;
    }
    if (c->pCtfImmGetTMAEFlags() != (TF_TMF_IMMERSIVEMODE | TF_TMAE_COMLESS)) {
        c->pCtfImmLastEnabledWndDestroy(FALSE);
        c->pCoUninitialize();
        return 9;
    }

    c->pCtfImmLastEnabledWndDestroy(FALSE);
    c->pCoUninitialize();
    c->ok = 1;
    return 0;
}

static DWORD WINAPI sta_negative_thread(LPVOID param) {
    THREAD_CTX *c = (THREAD_CTX *)param;
    if (c->pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED_VAL) != S_OK) return 1;
    if (c->pCtfImmTIMActivate((HKL)(ULONG_PTR)0x04090409u) != S_OK) {
        c->pCoUninitialize();
        return 2;
    }
    if (c->pCtfImmGetTMAEFlags() != 0u) {
        c->pCtfImmLastEnabledWndDestroy(FALSE);
        c->pCoUninitialize();
        return 3;
    }
    c->pCtfImmLastEnabledWndDestroy(FALSE);
    c->pCoUninitialize();
    c->ok = 1;
    return 0;
}

static DWORD WINAPI disabled_tsf_mta_thread(LPVOID param) {
    THREAD_CTX *c = (THREAD_CTX *)param;
    if (c->pCoInitializeEx(NULL, COINIT_MULTITHREADED_VAL) != S_OK) return 1;
    if (!c->pImmDisableTextFrameService(0)) {
        c->pCoUninitialize();
        return 2;
    }
    if (c->pCtfImmTIMActivate((HKL)(ULONG_PTR)0x04090409u) != S_OK) {
        c->pCoUninitialize();
        return 3;
    }
    if (c->pCtfImmGetTMAEFlags() != 0u) {
        c->pCoUninitialize();
        return 4;
    }
    c->pCoUninitialize();
    c->ok = 1;
    return 0;
}

static int run_worker(LPTHREAD_START_ROUTINE proc, THREAD_CTX *ctx) {
    ctx->ok = 0;
    HANDLE th = CreateThread(NULL, 0, proc, ctx, 0, NULL);
    if (th == NULL) return 0;
    DWORD wait_rc = WaitForSingleObject(th, 5000);
    DWORD exit_code = 99u;
    BOOL got_code = GetExitCodeThread(th, &exit_code);
    CloseHandle(th);
    if (got_code && exit_code) SetLastError(exit_code);
    return wait_rc == WAIT_OBJECT_0 && got_code && exit_code == 0u && ctx->ok == 1;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    HMODULE ctf = LoadLibraryW(L"msctf.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && imm != NULL && ctf != NULL && ole != NULL && u32 != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(imm) && is_port_builtin(ctf));
    CHECK(is_port_builtin(ole) && is_port_builtin(u32) && is_port_builtin(adv));

    GET(imm, fn_CtfImmGetTMAEFlags, CtfImmGetTMAEFlags);
    GET(imm, fn_CtfImmSetAppCompatFlags, CtfImmSetAppCompatFlags);
    GET(imm, fn_CtfImmSetCiceroStartInThread, CtfImmSetCiceroStartInThread);
    GET(imm, fn_CtfImmTIMActivate, CtfImmTIMActivate);
    GET(imm, fn_CtfImmLastEnabledWndDestroy, CtfImmLastEnabledWndDestroy);
    GET(imm, fn_ImmDisableLegacyIME, ImmDisableLegacyIME);
    GET(imm, fn_ImmDisableTextFrameService, ImmDisableTextFrameService);
    GET(ctf, fn_TF_CreateThreadMgr, TF_CreateThreadMgr);
    GET(ctf, fn_TF_CreateThreadMgr, TF_GetThreadMgr);
    GET(ctf, fn_TF_GetThreadFlags, TF_GetThreadFlags);
    GET(ole, fn_CoInitializeEx, CoInitializeEx);
    GET(ole, fn_CoUninitialize, CoUninitialize);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegDeleteKeyW, RegDeleteKeyW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    /* 1. Default clean thread returns 0 (not SYSTEM, not Winlogon, not immersive, not COM-less)
     *    and preserves GetLastError. */
    SetLastError(0x4242u);
    DWORD base_flags = pCtfImmGetTMAEFlags();
    CHECK(base_flags == 0u);
    CHECK((base_flags & (TF_TMAE_SECUREMODE | TF_TMF_ACTIVATED)) == 0u);
    CHECK(GetLastError() == 0x4242u);

    /* 2. Negative check: CtfImmSetAppCompatFlags targets g_aimm_compat_flags (ImmGetAppCompatFlags)
     *    and does not alter CtfImmGetTMAEFlags. */
    pCtfImmSetAppCompatFlags(0x03000000u);
    CHECK(pCtfImmGetTMAEFlags() == 0u);
    pCtfImmSetAppCompatFlags(0x00000004u);
    CHECK(pCtfImmGetTMAEFlags() == 0u);
    pCtfImmSetAppCompatFlags(0u);

    /* 3. Worker-thread checks: ImmDisableLegacyIME + msctf consumer, late window rejection,
     *    MTA COM-less activation, STA contrast, and disabled-TSF contrast. */
    THREAD_CTX tctx;
    tctx.pCtfImmGetTMAEFlags = pCtfImmGetTMAEFlags;
    tctx.pCtfImmSetCiceroStartInThread = pCtfImmSetCiceroStartInThread;
    tctx.pCtfImmTIMActivate = pCtfImmTIMActivate;
    tctx.pCtfImmLastEnabledWndDestroy = pCtfImmLastEnabledWndDestroy;
    tctx.pImmDisableLegacyIME = pImmDisableLegacyIME;
    tctx.pImmDisableTextFrameService = pImmDisableTextFrameService;
    tctx.pTF_CreateThreadMgr = pTF_CreateThreadMgr;
    tctx.pTF_GetThreadMgr = pTF_GetThreadMgr;
    tctx.pTF_GetThreadFlags = pTF_GetThreadFlags;
    tctx.pCoInitializeEx = pCoInitializeEx;
    tctx.pCoUninitialize = pCoUninitialize;
    tctx.pCreateWindowExW = pCreateWindowExW;
    tctx.pDestroyWindow = pDestroyWindow;
    tctx.ok = 0;

    CHECK(run_worker(legacy_and_consumer_thread, &tctx));
    /* Main thread stays 0 while worker enabled legacy IME disable. */
    CHECK(pCtfImmGetTMAEFlags() == 0u);

    CHECK(run_worker(late_legacy_window_thread, &tctx));
    CHECK(run_worker(mta_comless_thread, &tctx));
    CHECK(run_worker(sta_negative_thread, &tctx));
    CHECK(run_worker(disabled_tsf_mta_thread, &tctx));

    /* 4. Registry producer: HKLM\SOFTWARE\Microsoft\CTF\Compatibility\<exe_leaf> "Compatibility". */
    WCHAR exe_path[MAX_PATH];
    DWORD exe_len = GetModuleFileNameW(NULL, exe_path, MAX_PATH);
    CHECK(exe_len > 0u && exe_len < MAX_PATH);
    const WCHAR *leaf = exe_path;
    for (DWORD i = 0; i < exe_len; i++) {
        if (exe_path[i] == L'\\' || exe_path[i] == L'/') {
            leaf = exe_path + i + 1;
        }
    }
    CHECK(leaf[0] != L'\0');

    WCHAR subkey[512];
    const WCHAR *prefix = L"SOFTWARE\\Microsoft\\CTF\\Compatibility\\";
    size_t plen = wcslen(prefix);
    size_t llen = wcslen(leaf);
    CHECK(plen + llen + 1u < sizeof(subkey) / sizeof(subkey[0]));
    memcpy(subkey, prefix, plen * sizeof(WCHAR));
    memcpy(subkey + plen, leaf, (llen + 1u) * sizeof(WCHAR));

    HKEY hk = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, &disp) == 0);

    /* Non-DWORD value type is ignored. */
    static const WCHAR bad_str[] = L"4";
    CHECK(pRegSetValueExW(hk, L"Compatibility", 0, REG_SZ, (const BYTE *)bad_str, sizeof(bad_str)) == 0);
    CHECK(pCtfImmGetTMAEFlags() == 0u);

    /* REG_DWORD with bit 0x4 clear leaves TF_TMAE_COMLESS clear. */
    DWORD compat_val = 0x00000003u;
    CHECK(pRegSetValueExW(hk, L"Compatibility", 0, REG_DWORD, (const BYTE *)&compat_val, sizeof(compat_val)) == 0);
    CHECK(pCtfImmGetTMAEFlags() == 0u);

    /* REG_DWORD with bit 0x4 set flips TF_TMAE_COMLESS ON without clobbering LastError. */
    compat_val = 0x00000014u;
    CHECK(pRegSetValueExW(hk, L"Compatibility", 0, REG_DWORD, (const BYTE *)&compat_val, sizeof(compat_val)) == 0);
    SetLastError(0x9988u);
    CHECK(pCtfImmGetTMAEFlags() == TF_TMAE_COMLESS);
    CHECK(GetLastError() == 0x9988u);

    /* Clean up registry key and verify flags return to 0. */
    CHECK(pRegDeleteValueW(hk, L"Compatibility") == 0);
    CHECK(pRegCloseKey(hk) == 0);
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, subkey) == 0);
    CHECK(pCtfImmGetTMAEFlags() == 0u);

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(ctf));
    CHECK(FreeLibrary(imm));

    puts("PASS zero_flags273");
    return 0;
}
