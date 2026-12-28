// Group input: Win64 guest test for comctl32/comctl32_v6 #383 DoReaderMode,
// imm32 ImmIMP* + CtfImm* controls, and msctf TF_* guest-local helpers.
#undef _WIN32_WINNT
#include "check.h"
#include <winnls32.h>
#include <imm.h>
#include <objbase.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress(lib, #name); CHECK(p##name)

typedef struct tagREADERMODEINFO_W64 READERMODEINFO_W64;
typedef BOOL (CALLBACK *PFN_READER_SCROLL)(READERMODEINFO_W64 *, int, int);
typedef BOOL (CALLBACK *PFN_READER_TRANSLATE)(LPMSG);

struct tagREADERMODEINFO_W64 {
    UINT cbSize;
    HWND hwnd;
    DWORD fFlags;
    LPRECT prc;
    PFN_READER_SCROLL pfnScroll;
    PFN_READER_TRANSLATE pfnTranslateDispatch;
    LPARAM lParam;
};

_Static_assert(sizeof(READERMODEINFO_W64) == 56, "Win64 READERMODEINFO size");

typedef VOID (WINAPI *fn_DoReaderMode)(void *);
typedef BOOL (WINAPI *fn_ImmIMPGetIMEA)(HWND, LPIMEPROA);
typedef BOOL (WINAPI *fn_ImmIMPGetIMEW)(HWND, LPIMEPROW);
typedef BOOL (WINAPI *fn_ImmIMPQueryIMEA)(LPIMEPROA);
typedef BOOL (WINAPI *fn_ImmIMPQueryIMEW)(LPIMEPROW);
typedef BOOL (WINAPI *fn_ImmIMPSetIMEA)(HWND, LPIMEPROA);
typedef BOOL (WINAPI *fn_ImmIMPSetIMEW)(HWND, LPIMEPROW);

typedef VOID (WINAPI *fn_CtfImmSetCiceroStartInThread)(BOOL);
typedef BOOL (WINAPI *fn_CtfImmIsCiceroStartedInThread)(void);
typedef VOID (WINAPI *fn_CtfImmSetAppCompatFlags)(DWORD);
typedef BOOL (WINAPI *fn_CtfImmGenerateMessage)(HIMC, BOOL);
typedef LRESULT (WINAPI *fn_CtfImmDispatchDefImeMessage)(HWND, UINT, WPARAM, LPARAM);
typedef HRESULT (WINAPI *fn_CtfImmTIMActivate)(HKL);
typedef HRESULT (WINAPI *fn_CtfImmLastEnabledWndDestroy)(BOOL);
typedef VOID (WINAPI *fn_CtfImmEnterCoInitCountSkipMode)(void);
typedef BOOL (WINAPI *fn_CtfImmLeaveCoInitCountSkipMode)(void);
typedef VOID (WINAPI *fn_CtfImmCoUninitialize)(void);
typedef BOOL (WINAPI *fn_CtfImmIsGuidMapEnable)(HIMC);
typedef HRESULT (WINAPI *fn_CtfImmGetGuidAtom)(HIMC, DWORD, LPDWORD);

typedef HIMC (WINAPI *fn_ImmCreateContext)(void);
typedef BOOL (WINAPI *fn_ImmDestroyContext)(HIMC);
typedef void *(WINAPI *fn_ImmLockIMC)(HIMC);
typedef BOOL (WINAPI *fn_ImmUnlockIMC)(HIMC);
typedef HIMCC (WINAPI *fn_ImmReSizeIMCC)(HIMCC, DWORD);
typedef void *(WINAPI *fn_ImmLockIMCC)(HIMCC);
typedef BOOL (WINAPI *fn_ImmUnlockIMCC)(HIMCC);

typedef HRESULT (WINAPI *fn_TF_GetGlobalCompartment)(void **);
typedef HRESULT (WINAPI *fn_TF_GetInputScope)(HWND, void **);
typedef HRESULT (WINAPI *fn_TF_InvalidAssemblyListCache)(void);
typedef HANDLE (WINAPI *fn_TF_CreateCicLoadMutex)(LPBOOL);
typedef BOOL (WINAPI *fn_TF_InitSystem)(void);
typedef BOOL (WINAPI *fn_TF_IsCtfmonRunning)(void);
typedef HRESULT (WINAPI *fn_TF_InitMlngInfo)(void);
typedef int (WINAPI *fn_TF_MlngInfoCount)(void);
typedef HRESULT (WINAPI *fn_SetInputScope)(HWND, INT);
typedef void (WINAPI *fn_CoTaskMemFree)(LPVOID);

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, REFIID, void **);
    ULONG (WINAPI *AddRef)(void *);
    ULONG (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetInputScopes)(void *, INT **, UINT *);
} InputScopeVtbl;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, REFIID, void **);
    ULONG (WINAPI *AddRef)(void *);
    ULONG (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetCompartment)(void *, REFGUID, void **);
} CompMgrVtbl;

static int g_scroll_calls = 0;
static int g_last_dx = 0;
static int g_last_dy = 0;
static LPARAM g_last_lparam = 0;

static BOOL CALLBACK reader_scroll_cb(READERMODEINFO_W64 *prmi, int dx, int dy) {
    READERMODEINFO_W64 copy;
    memcpy(&copy, prmi, sizeof(copy));
    g_scroll_calls++;
    g_last_dx = dx;
    g_last_dy = dy;
    g_last_lparam = copy.lParam;
    return g_scroll_calls < 2 ? TRUE : FALSE;
}

static BOOL CALLBACK reader_translate_cb(LPMSG msg) {
    return msg && msg->message == WM_RBUTTONDOWN ? TRUE : FALSE;
}

int main(void) {
    HMODULE c5 = LoadLibraryW(L"comctl32.dll");
    HMODULE c6 = LoadLibraryW(L"comctl32_v6.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    HMODULE ctf = LoadLibraryW(L"msctf.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(c5 && c6 && imm && ctf && ole);

    // 1. comctl32 & comctl32_v6 ordinal #383 (DoReaderMode), ordinal-only visibility.
    fn_DoReaderMode r5 = (fn_DoReaderMode)(void *)GetProcAddress(c5, MAKEINTRESOURCEA(383));
    fn_DoReaderMode r6 = (fn_DoReaderMode)(void *)GetProcAddress(c6, MAKEINTRESOURCEA(383));
    CHECK(r5 && r6);
    CHECK(!GetProcAddress(c5, "DoReaderMode") && !GetProcAddress(c5, "#383"));
    CHECK(!GetProcAddress(c6, "DoReaderMode") && !GetProcAddress(c6, "#383"));

    HWND hwnd = CreateWindowExW(0, L"Static", NULL, 0, 0, 0, 100, 100, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(hwnd != NULL);

    r5(NULL);
    BYTE rect_raw[sizeof(RECT) + 4];
    RECT rc = { 10, 20, 30, 60 }; // center (20, 40)
    memcpy(rect_raw + 1, &rc, sizeof(rc));
    BYTE rmi_raw[sizeof(READERMODEINFO_W64) + 8];
    READERMODEINFO_W64 rmi;
    memset(&rmi, 0, sizeof(rmi));
    rmi.cbSize = sizeof(READERMODEINFO_W64);
    rmi.hwnd = hwnd;
    rmi.fFlags = 0x2 | 0x1; // RMF_VERTICALONLY | RMF_ZEROCURSOR
    rmi.prc = (LPRECT)(rect_raw + 1);
    rmi.pfnScroll = reader_scroll_cb;
    rmi.pfnTranslateDispatch = reader_translate_cb;
    rmi.lParam = 0x4242;
    memcpy(rmi_raw + 3, &rmi, sizeof(rmi));

    g_scroll_calls = 0;
    CHECK(PostMessageW(hwnd, WM_MOUSEMOVE, 0, MAKELPARAM(35, 55)));
    CHECK(PostMessageW(hwnd, WM_RBUTTONDOWN, 0, 0)); // eaten by translate callback
    CHECK(PostMessageW(hwnd, WM_MOUSEMOVE, 0, MAKELPARAM(25, 30))); // callback returns FALSE
    r5(rmi_raw + 3);
    CHECK(g_scroll_calls == 2 && g_last_dx == 0 && g_last_dy == -10 && g_last_lparam == 0x4242);
    CHECK(GetCapture() == NULL);

    // Also invoke via comctl32_v6 #383 with RMF_HORIZONTALONLY.
    rmi.fFlags = 0x4; // RMF_HORIZONTALONLY
    rmi.pfnTranslateDispatch = NULL;
    memcpy(rmi_raw + 3, &rmi, sizeof(rmi));
    g_scroll_calls = 0;
    CHECK(PostMessageW(hwnd, WM_MOUSEMOVE, 0, MAKELPARAM(29, 75)));
    CHECK(PostMessageW(hwnd, WM_LBUTTONDOWN, 0, 0));
    r6(rmi_raw + 3);
    CHECK(g_scroll_calls == 1 && g_last_dx == 9 && g_last_dy == 0);

    // 2. imm32 ImmIMP* + CtfImm* controls.
    GET(imm, fn_ImmIMPGetIMEA, ImmIMPGetIMEA);
    GET(imm, fn_ImmIMPGetIMEW, ImmIMPGetIMEW);
    GET(imm, fn_ImmIMPQueryIMEA, ImmIMPQueryIMEA);
    GET(imm, fn_ImmIMPQueryIMEW, ImmIMPQueryIMEW);
    GET(imm, fn_ImmIMPSetIMEA, ImmIMPSetIMEA);
    GET(imm, fn_ImmIMPSetIMEW, ImmIMPSetIMEW);
    GET(imm, fn_CtfImmSetCiceroStartInThread, CtfImmSetCiceroStartInThread);
    GET(imm, fn_CtfImmIsCiceroStartedInThread, CtfImmIsCiceroStartedInThread);
    GET(imm, fn_CtfImmSetAppCompatFlags, CtfImmSetAppCompatFlags);
    GET(imm, fn_CtfImmGenerateMessage, CtfImmGenerateMessage);
    GET(imm, fn_CtfImmDispatchDefImeMessage, CtfImmDispatchDefImeMessage);
    GET(imm, fn_CtfImmTIMActivate, CtfImmTIMActivate);
    GET(imm, fn_CtfImmLastEnabledWndDestroy, CtfImmLastEnabledWndDestroy);
    GET(imm, fn_CtfImmEnterCoInitCountSkipMode, CtfImmEnterCoInitCountSkipMode);
    GET(imm, fn_CtfImmLeaveCoInitCountSkipMode, CtfImmLeaveCoInitCountSkipMode);
    GET(imm, fn_CtfImmCoUninitialize, CtfImmCoUninitialize);
    GET(imm, fn_CtfImmIsGuidMapEnable, CtfImmIsGuidMapEnable);
    GET(imm, fn_CtfImmGetGuidAtom, CtfImmGetGuidAtom);
    GET(imm, fn_ImmCreateContext, ImmCreateContext);
    GET(imm, fn_ImmDestroyContext, ImmDestroyContext);
    GET(imm, fn_ImmLockIMC, ImmLockIMC);
    GET(imm, fn_ImmUnlockIMC, ImmUnlockIMC);
    GET(imm, fn_ImmReSizeIMCC, ImmReSizeIMCC);
    GET(imm, fn_ImmLockIMCC, ImmLockIMCC);
    GET(imm, fn_ImmUnlockIMCC, ImmUnlockIMCC);

    CHECK(!pImmIMPGetIMEA(hwnd, NULL) && !pImmIMPSetIMEW(hwnd, NULL));
    BYTE prow_raw[sizeof(IMEPROW) + 4];
    IMEPROW prow;
    memset(&prow, 0, sizeof(prow));
    wcscpy(prow.szName, L"GuestIme");
    wcscpy(prow.szDescription, L"Synthetic Guest IME");
    memcpy(prow_raw + 1, &prow, sizeof(prow));
    CHECK(pImmIMPSetIMEW(hwnd, (LPIMEPROW)(prow_raw + 1)));

    IMEPROA proa;
    memset(&proa, 0, sizeof(proa));
    CHECK(pImmIMPGetIMEA(hwnd, &proa));
    CHECK(strcmp((const char *)proa.szName, "GuestIme") == 0);
    CHECK(pImmIMPQueryIMEA(&proa));

    IMEPROW qprow;
    memset(&qprow, 0, sizeof(qprow));
    CHECK(pImmIMPQueryIMEW(&qprow));
    CHECK(wcscmp(qprow.szName, L"GuestIme") == 0);
    CHECK(pImmIMPGetIMEW(hwnd, &qprow));

    // Clear via ANSI variant.
    memset(&proa, 0, sizeof(proa));
    CHECK(pImmIMPSetIMEA(hwnd, &proa));

    // CtfImm lifecycle & skip mode.
    pCtfImmSetAppCompatFlags(0x02000000);
    pCtfImmSetCiceroStartInThread(TRUE);
    CHECK(pCtfImmIsCiceroStartedInThread() == TRUE);
    pCtfImmSetCiceroStartInThread(FALSE);
    CHECK(pCtfImmIsCiceroStartedInThread() == FALSE);
    CHECK(pCtfImmTIMActivate((HKL)(uintptr_t)0x04090409) == S_OK);
    CHECK(pCtfImmIsCiceroStartedInThread() == TRUE);
    CHECK(pCtfImmLastEnabledWndDestroy(FALSE) == S_OK);
    CHECK(pCtfImmIsCiceroStartedInThread() == FALSE);

    CHECK(!pCtfImmLeaveCoInitCountSkipMode());
    pCtfImmEnterCoInitCountSkipMode();
    pCtfImmCoUninitialize();
    CHECK(pCtfImmLeaveCoInitCountSkipMode());
    CHECK(!pCtfImmLeaveCoInitCountSkipMode());
    pCtfImmCoUninitialize();

    // CtfImmGenerateMessage + CtfImmDispatchDefImeMessage + GuidAtom.
    HIMC himc = pImmCreateContext();
    CHECK(himc != NULL);
    BYTE *imc = (BYTE *)pImmLockIMC(himc);
    CHECK(imc != NULL);
    memcpy(imc + 0, &hwnd, sizeof(hwnd)); // INPUTCONTEXT.hWnd
    HIMCC hmsg = NULL;
    memcpy(&hmsg, imc + 328, sizeof(hmsg)); // INPUTCONTEXT.hMsgBuf
    hmsg = pImmReSizeIMCC(hmsg, 24);
    CHECK(hmsg != NULL);
    memcpy(imc + 328, &hmsg, sizeof(hmsg));
    BYTE *mbuf = (BYTE *)pImmLockIMCC(hmsg);
    CHECK(mbuf != NULL);
    UINT imemsg = WM_IME_NOTIFY;
    WPARAM imewp = 0x21;
    LPARAM imelp = 0x34;
    memset(mbuf, 0, 24);
    memcpy(mbuf + 0, &imemsg, 4);
    memcpy(mbuf + 8, &imewp, 8);
    memcpy(mbuf + 16, &imelp, 8);
    pImmUnlockIMCC(hmsg);
    DWORD mcnt = 1;
    memcpy(imc + 320, &mcnt, 4); // INPUTCONTEXT.dwNumMsgBuf
    pImmUnlockIMC(himc);

    CHECK(!pCtfImmGenerateMessage(NULL, FALSE));
    CHECK(pCtfImmGenerateMessage(himc, FALSE));
    MSG got;
    CHECK(PeekMessageW(&got, hwnd, WM_IME_NOTIFY, WM_IME_NOTIFY, PM_REMOVE));
    CHECK(got.wParam == 0x21 && got.lParam == 0x34);
    CHECK(pCtfImmDispatchDefImeMessage(hwnd, WM_IME_NOTIFY, 0, 0) == 0);
    CHECK(!pCtfImmIsGuidMapEnable(himc));
    BYTE atom_raw[8];
    memset(atom_raw, 0xaa, sizeof(atom_raw));
    CHECK(pCtfImmGetGuidAtom(himc, 0, NULL) == E_INVALIDARG);
    CHECK(pCtfImmGetGuidAtom(himc, 0, (LPDWORD)(atom_raw + 1)) == S_OK);
    DWORD atom = 0xffffffff;
    memcpy(&atom, atom_raw + 1, 4);
    CHECK(atom == 0 && atom_raw[0] == 0xaa && atom_raw[5] == 0xaa);
    CHECK(pImmDestroyContext(himc));

    // 3. msctf TF_* helpers.
    GET(ctf, fn_TF_GetGlobalCompartment, TF_GetGlobalCompartment);
    GET(ctf, fn_TF_GetInputScope, TF_GetInputScope);
    GET(ctf, fn_TF_InvalidAssemblyListCache, TF_InvalidAssemblyListCache);
    GET(ctf, fn_TF_CreateCicLoadMutex, TF_CreateCicLoadMutex);
    GET(ctf, fn_TF_InitSystem, TF_InitSystem);
    GET(ctf, fn_TF_IsCtfmonRunning, TF_IsCtfmonRunning);
    GET(ctf, fn_TF_InitMlngInfo, TF_InitMlngInfo);
    GET(ctf, fn_TF_MlngInfoCount, TF_MlngInfoCount);
    GET(ctf, fn_SetInputScope, SetInputScope);
    GET(ole, fn_CoTaskMemFree, CoTaskMemFree);

    CHECK(pTF_GetGlobalCompartment(NULL) == E_INVALIDARG);
    BYTE cm_raw[16];
    CHECK(pTF_GetGlobalCompartment((void **)(cm_raw + 1)) == S_OK);
    void *cm = NULL;
    memcpy(&cm, cm_raw + 1, sizeof(cm));
    CHECK(cm != NULL);
    CompMgrVtbl *cm_vt = *(CompMgrVtbl **)cm;
    cm_vt->Release(cm);

    CHECK(pTF_GetInputScope(NULL, NULL) == E_INVALIDARG);
    CHECK(pSetInputScope(hwnd, 29) == S_OK);
    void *scope = NULL;
    CHECK(pTF_GetInputScope(hwnd, &scope) == S_OK && scope != NULL);
    InputScopeVtbl *is_vt = *(InputScopeVtbl **)scope;
    INT *ids = NULL;
    UINT id_cnt = 0;
    CHECK(is_vt->GetInputScopes(scope, &ids, &id_cnt) == S_OK && id_cnt == 1 && ids && ids[0] == 29);
    pCoTaskMemFree(ids);
    is_vt->Release(scope);

    BYTE wl_raw[8];
    memset(wl_raw, 0x55, sizeof(wl_raw));
    HANDLE hmut = pTF_CreateCicLoadMutex((LPBOOL)(wl_raw + 1));
    CHECK(hmut != NULL);
    BOOL is_wl = TRUE;
    memcpy(&is_wl, wl_raw + 1, sizeof(BOOL));
    CHECK(is_wl == FALSE && wl_raw[0] == 0x55 && wl_raw[5] == 0x55);
    CHECK(CloseHandle(hmut));

    CHECK(pTF_InitMlngInfo() == S_OK && pTF_MlngInfoCount() > 0);
    CHECK(pTF_InvalidAssemblyListCache() == S_OK && pTF_MlngInfoCount() == 0);
    CHECK(pTF_InitSystem() == TRUE && pTF_MlngInfoCount() > 0);
    CHECK(pTF_IsCtfmonRunning() == TRUE);

    CHECK(DestroyWindow(hwnd));
    puts("PASS input");
    return 0;
}
