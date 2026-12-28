// Win64 guest test for winscard.dll reader/release events and imm32.dll
// layout/info, console activation, WM_IME_SYSTEM, and mapped-file menu exports.
// Strictly guest-local; covers every provider via GetProcAddress with positive,
// negative, callback, and unaligned-buffer checks.
#undef _WIN32_WINNT
#include "check.h"
#include <winscard.h>
#include <imm.h>
#include <stddef.h>

#define GET(mod, type, name) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define IMEINFOEX_SIZE        352u
#define IMEINFOEX_LOAD_OFF    0x04Cu
#define IMEINFOEX_WINVER_OFF  0x054u
#define IMEINFOEX_DESC_OFF    0x058u
#define IMEINFOEX_FILE_OFF    0x0BCu
#ifndef IMEVER_0400
#define IMEVER_0400           0x00040000u
#endif

#define IME_INFO_EX_KBD       0u
#define IME_INFO_EX_KBD_TFS   1u
#define IME_INFO_EX_WINDOW    2u
#define IME_INFO_EX_FILENAME  3u

#define IMS_SENDNOTIFICATION  0x1Fu
#define IMS_COMPLETECOMPSTR   0x20u
#define IMS_SETLANGBAND       0x23u
#define IMS_UNSETLANGBAND     0x24u
#define WM_USER_LANGBAND      (WM_USER + 0x105u)

typedef struct {
    DWORD     dwVersion;
    DWORD     dwBufferSize;
    DWORD     dwFlags;
    DWORD     dwType;
    ULONG_PTR dwParentOffset;
    ULONG_PTR dwItemsOffset;
    DWORD     dwCount;
    DWORD     dwPad;
    ULONG_PTR dwBitmapListOffset;
    ULONG_PTR dwEndOffset;
} IMEMENUINFO_W64;

_Static_assert(sizeof(IMEMENUINFO_W64) == 56, "Win64 IMEMENUINFO size");
_Static_assert(offsetof(IMEMENUINFO_W64, dwParentOffset) == 16, "dwParentOffset");
_Static_assert(offsetof(IMEMENUINFO_W64, dwItemsOffset) == 24, "dwItemsOffset");
_Static_assert(offsetof(IMEMENUINFO_W64, dwCount) == 32, "dwCount");
_Static_assert(offsetof(IMEMENUINFO_W64, dwBitmapListOffset) == 40, "dwBitmapListOffset");
_Static_assert(offsetof(IMEMENUINFO_W64, dwEndOffset) == 48, "dwEndOffset");

typedef HANDLE (WINAPI *fn_SCardAccessStartedEvent)(void);
typedef void   (WINAPI *fn_SCardReleaseStartedEvent)(void);
typedef HANDLE (WINAPI *fn_SCardAccessNewReaderEvent)(void);
typedef void   (WINAPI *fn_SCardReleaseNewReaderEvent)(void);
typedef void   (WINAPI *fn_SCardReleaseAllEvents)(void);
typedef LONG   (WINAPI *fn_SCardEstablishContext)(DWORD, LPCVOID, LPCVOID, LPSCARDCONTEXT);
typedef LONG   (WINAPI *fn_SCardReleaseContext)(SCARDCONTEXT);
typedef LONG   (WINAPI *fn_SCardIntroduceReaderA)(SCARDCONTEXT, LPCSTR, LPCSTR);
typedef LONG   (WINAPI *fn_SCardIntroduceReaderW)(SCARDCONTEXT, LPCWSTR, LPCWSTR);
typedef LONG   (WINAPI *fn_SCardAddReaderToGroupA)(SCARDCONTEXT, LPCSTR, LPCSTR);
typedef LONG   (WINAPI *fn_SCardForgetReaderA)(SCARDCONTEXT, LPCSTR);
typedef LONG   (WINAPI *fn_SCardForgetReaderW)(SCARDCONTEXT, LPCWSTR);
typedef LONG   (WINAPI *fn_SCardForgetReaderGroupA)(SCARDCONTEXT, LPCSTR);

typedef BOOL    (WINAPI *fn_ImmGetImeInfoEx)(void *, DWORD, const void *);
typedef BOOL    (WINAPI *fn_ImmLoadLayout)(HKL, void *);
typedef BOOL    (WINAPI *fn_ImmSetActiveContextConsoleIME)(HWND, BOOL);
typedef LRESULT (WINAPI *fn_ImmSystemHandler)(HIMC, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_ImmPutImeMenuItemsIntoMappedFile)(HIMC);
typedef HIMC    (WINAPI *fn_ImmGetContext)(HWND);
typedef BOOL    (WINAPI *fn_ImmReleaseContext)(HWND, HIMC);
typedef HIMC    (WINAPI *fn_ImmAssociateContext)(HWND, HIMC);
typedef BOOL    (WINAPI *fn_ImmSetCompositionStringW)(HIMC, DWORD, LPCVOID, DWORD, LPCVOID, DWORD);
typedef LONG    (WINAPI *fn_ImmGetCompositionStringW)(HIMC, DWORD, LPVOID, DWORD);
typedef BOOL    (WINAPI *fn_NtUserSetImeInfoEx)(const void *);

typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);

static int g_setctx_true = 0;
static int g_setctx_false = 0;
static int g_end_comp = 0;
static int g_langband_set = 0;
static int g_langband_unset = 0;

static LRESULT CALLBACK zero_reader_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_IME_SETCONTEXT) {
        if (wp) g_setctx_true++;
        else g_setctx_false++;
        return 0;
    }
    if (msg == WM_IME_ENDCOMPOSITION) {
        g_end_comp++;
        return 0;
    }
    if (msg == WM_USER_LANGBAND) {
        if (lp) {
            g_langband_set++;
            return 0x1337;
        }
        g_langband_unset++;
        return 0x1338;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE sc  = LoadLibraryW(L"winscard.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    HMODULE w32 = LoadLibraryW(L"win32u.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(sc && imm && w32 && adv);

    // -----------------------------------------------------------------------
    // 1. winscard.dll: SCardAccessNewReaderEvent, SCardReleaseNewReaderEvent,
    //    SCardReleaseAllEvents (plus StartedEvent refcounting & reader signal)
    // -----------------------------------------------------------------------
    GET(sc, fn_SCardAccessStartedEvent, SCardAccessStartedEvent);
    GET(sc, fn_SCardReleaseStartedEvent, SCardReleaseStartedEvent);
    GET(sc, fn_SCardAccessNewReaderEvent, SCardAccessNewReaderEvent);
    GET(sc, fn_SCardReleaseNewReaderEvent, SCardReleaseNewReaderEvent);
    GET(sc, fn_SCardReleaseAllEvents, SCardReleaseAllEvents);
    GET(sc, fn_SCardEstablishContext, SCardEstablishContext);
    GET(sc, fn_SCardReleaseContext, SCardReleaseContext);
    GET(sc, fn_SCardIntroduceReaderA, SCardIntroduceReaderA);
    GET(sc, fn_SCardIntroduceReaderW, SCardIntroduceReaderW);
    GET(sc, fn_SCardAddReaderToGroupA, SCardAddReaderToGroupA);
    GET(sc, fn_SCardForgetReaderA, SCardForgetReaderA);
    GET(sc, fn_SCardForgetReaderW, SCardForgetReaderW);
    GET(sc, fn_SCardForgetReaderGroupA, SCardForgetReaderGroupA);

    // Negative / idle releases must not fault.
    pSCardReleaseAllEvents();
    pSCardReleaseNewReaderEvent();
    pSCardReleaseStartedEvent();

    SCARDCONTEXT ctx = 0;
    CHECK(pSCardEstablishContext(SCARD_SCOPE_USER, NULL, NULL, &ctx) == SCARD_S_SUCCESS);

    HANDLE hnr1 = pSCardAccessNewReaderEvent();
    CHECK(hnr1 != NULL);
    CHECK(WaitForSingleObject(hnr1, 0) == WAIT_TIMEOUT);

    // Second access returns the same refcounted handle.
    HANDLE hnr2 = pSCardAccessNewReaderEvent();
    CHECK(hnr2 == hnr1);

    // Introducing a new reader signals the event; re-introducing the same reader does not.
    CHECK(pSCardIntroduceReaderA(ctx, "ZeroGuestReaderA", NULL) == SCARD_S_SUCCESS);
    CHECK(WaitForSingleObject(hnr1, 0) == WAIT_OBJECT_0);
    CHECK(ResetEvent(hnr1));
    CHECK(WaitForSingleObject(hnr1, 0) == WAIT_TIMEOUT);
    CHECK(pSCardIntroduceReaderA(ctx, "ZeroGuestReaderA", NULL) == SCARD_S_SUCCESS);
    CHECK(WaitForSingleObject(hnr1, 0) == WAIT_TIMEOUT);

    // Wide reader introduction and group-based new reader introduction both signal.
    CHECK(pSCardIntroduceReaderW(ctx, L"ZeroGuestReaderW", NULL) == SCARD_S_SUCCESS);
    CHECK(WaitForSingleObject(hnr1, 0) == WAIT_OBJECT_0);
    CHECK(ResetEvent(hnr1));
    CHECK(pSCardAddReaderToGroupA(ctx, "ZeroGuestReaderG", "ZeroGuestGrp") == SCARD_S_SUCCESS);
    CHECK(WaitForSingleObject(hnr1, 0) == WAIT_OBJECT_0);

    // Refcount release: first release keeps handle live; second release closes it.
    pSCardReleaseNewReaderEvent();
    CHECK(WaitForSingleObject(hnr1, 0) == WAIT_OBJECT_0);
    pSCardReleaseNewReaderEvent();
    SetLastError(0);
    CHECK(WaitForSingleObject(hnr1, 0) == WAIT_FAILED);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    pSCardReleaseNewReaderEvent(); // extra release is safe

    // SCardReleaseAllEvents closes both Started and NewReader handles even at refcount > 1.
    HANDLE hs1 = pSCardAccessStartedEvent();
    HANDLE hs2 = pSCardAccessStartedEvent();
    CHECK(hs1 != NULL && hs2 == hs1);
    CHECK(WaitForSingleObject(hs1, 0) == WAIT_OBJECT_0);

    HANDLE hnr3 = pSCardAccessNewReaderEvent();
    HANDLE hnr4 = pSCardAccessNewReaderEvent();
    CHECK(hnr3 != NULL && hnr4 == hnr3);
    CHECK(WaitForSingleObject(hnr3, 0) == WAIT_TIMEOUT);

    pSCardReleaseAllEvents();
    CHECK(WaitForSingleObject(hs1, 0) == WAIT_FAILED);
    CHECK(WaitForSingleObject(hnr3, 0) == WAIT_FAILED);

    // Fresh acquisition after SCardReleaseAllEvents works cleanly.
    HANDLE hs3 = pSCardAccessStartedEvent();
    HANDLE hnr5 = pSCardAccessNewReaderEvent();
    CHECK(hs3 != NULL && hnr5 != NULL);
    CHECK(WaitForSingleObject(hs3, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(hnr5, 0) == WAIT_TIMEOUT);
    pSCardReleaseStartedEvent();
    pSCardReleaseNewReaderEvent();
    CHECK(WaitForSingleObject(hs3, 0) == WAIT_FAILED);
    CHECK(WaitForSingleObject(hnr5, 0) == WAIT_FAILED);

    CHECK(pSCardForgetReaderA(ctx, "ZeroGuestReaderA") == SCARD_S_SUCCESS);
    CHECK(pSCardForgetReaderW(ctx, L"ZeroGuestReaderW") == SCARD_S_SUCCESS);
    CHECK(pSCardForgetReaderA(ctx, "ZeroGuestReaderG") == SCARD_S_SUCCESS);
    CHECK(pSCardForgetReaderGroupA(ctx, "ZeroGuestGrp") == SCARD_S_SUCCESS);
    CHECK(pSCardReleaseContext(ctx) == SCARD_S_SUCCESS);

    // -----------------------------------------------------------------------
    // 2. imm32.dll: ImmLoadLayout, ImmGetImeInfoEx, ImmSetActiveContextConsoleIME,
    //    ImmSystemHandler, ImmPutImeMenuItemsIntoMappedFile
    // -----------------------------------------------------------------------
    GET(imm, fn_ImmGetImeInfoEx, ImmGetImeInfoEx);
    GET(imm, fn_ImmLoadLayout, ImmLoadLayout);
    GET(imm, fn_ImmSetActiveContextConsoleIME, ImmSetActiveContextConsoleIME);
    GET(imm, fn_ImmSystemHandler, ImmSystemHandler);
    GET(imm, fn_ImmPutImeMenuItemsIntoMappedFile, ImmPutImeMenuItemsIntoMappedFile);
    GET(imm, fn_ImmGetContext, ImmGetContext);
    GET(imm, fn_ImmReleaseContext, ImmReleaseContext);
    GET(imm, fn_ImmAssociateContext, ImmAssociateContext);
    GET(imm, fn_ImmSetCompositionStringW, ImmSetCompositionStringW);
    GET(imm, fn_ImmGetCompositionStringW, ImmGetCompositionStringW);
    GET(w32, fn_NtUserSetImeInfoEx, NtUserSetImeInfoEx);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteKeyW, RegDeleteKeyW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    // ImmLoadLayout + ImmGetImeInfoEx (unaligned guest buffers + negative checks)
    const HKL synth_hkl = (HKL)(uintptr_t)0xE0F20411u;
    const WCHAR *layout_subkey = L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\e0f20411";
    BYTE info_raw[IMEINFOEX_SIZE + 8];
    memset(info_raw, 0xA5, sizeof(info_raw));
    BYTE *info_unaligned = info_raw + 1;

    CHECK(!pImmLoadLayout(NULL, info_unaligned));
    CHECK(!pImmLoadLayout(synth_hkl, NULL));
    CHECK(!pImmLoadLayout(synth_hkl, info_unaligned)); // not yet registered

    HKEY hkey = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, layout_subkey, 0, NULL, 0,
                           KEY_WRITE, NULL, &hkey, &disp) == ERROR_SUCCESS);
    const WCHAR ime_file[] = L"zero_guest.ime";
    const WCHAR ime_desc[] = L"Zero Guest IME";
    CHECK(pRegSetValueExW(hkey, L"Ime File", 0, REG_SZ,
                          (const BYTE *)ime_file, sizeof(ime_file)) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(hkey, L"Layout Text", 0, REG_SZ,
                          (const BYTE *)ime_desc, sizeof(ime_desc)) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);

    CHECK(pImmLoadLayout(synth_hkl, info_unaligned));
    CHECK(info_raw[0] == 0xA5 && info_raw[1 + IMEINFOEX_SIZE] == 0xA5);

    HKL out_hkl = NULL;
    DWORD out_winver = 0;
    WCHAR out_file[80];
    WCHAR out_desc[50];
    memcpy(&out_hkl, info_unaligned, sizeof(out_hkl));
    memcpy(&out_winver, info_unaligned + IMEINFOEX_WINVER_OFF, sizeof(out_winver));
    memcpy(out_file, info_unaligned + IMEINFOEX_FILE_OFF, sizeof(out_file));
    memcpy(out_desc, info_unaligned + IMEINFOEX_DESC_OFF, sizeof(out_desc));
    CHECK(out_hkl == synth_hkl);
    CHECK(out_winver == IMEVER_0400);
    CHECK(wcscmp(out_file, L"zero_guest.ime") == 0);
    CHECK(wcscmp(out_desc, L"Zero Guest IME") == 0);

    // Register in win32u IMEINFOEX table and query back via ImmGetImeInfoEx.
    CHECK(pNtUserSetImeInfoEx(info_unaligned));

    BYTE key_raw[16];
    memset(key_raw, 0, sizeof(key_raw));
    memcpy(key_raw + 3, &synth_hkl, sizeof(synth_hkl));

    BYTE out_raw[IMEINFOEX_SIZE + 8];
    memset(out_raw, 0x5A, sizeof(out_raw));
    BYTE *out_unaligned = out_raw + 3;

    CHECK(!pImmGetImeInfoEx(NULL, IME_INFO_EX_KBD, key_raw + 3));
    CHECK(!pImmGetImeInfoEx(out_unaligned, IME_INFO_EX_KBD, NULL));
    CHECK(!pImmGetImeInfoEx(out_unaligned, IME_INFO_EX_WINDOW, key_raw + 3));
    CHECK(!pImmGetImeInfoEx(out_unaligned, 99u, key_raw + 3));

    CHECK(pImmGetImeInfoEx(out_unaligned, IME_INFO_EX_KBD, key_raw + 3));
    CHECK(out_raw[2] == 0x5A && out_raw[3 + IMEINFOEX_SIZE] == 0x5A);
    memcpy(&out_hkl, out_unaligned, sizeof(out_hkl));
    memcpy(out_file, out_unaligned + IMEINFOEX_FILE_OFF, sizeof(out_file));
    CHECK(out_hkl == synth_hkl && wcscmp(out_file, L"zero_guest.ime") == 0);

    // Case-insensitive filename search + TFS layout search.
    memset(out_raw, 0x5A, sizeof(out_raw));
    CHECK(pImmGetImeInfoEx(out_unaligned, IME_INFO_EX_FILENAME, L"ZERO_GUEST.IME"));
    memcpy(&out_hkl, out_unaligned, sizeof(out_hkl));
    CHECK(out_hkl == synth_hkl);

    memset(out_raw, 0x5A, sizeof(out_raw));
    CHECK(pImmGetImeInfoEx(out_unaligned, IME_INFO_EX_KBD_TFS, key_raw + 3));
    memcpy(&out_hkl, out_unaligned, sizeof(out_hkl));
    CHECK(out_hkl == synth_hkl);

    HKL missing_hkl = (HKL)(uintptr_t)0xE0FD0411u;
    CHECK(!pImmGetImeInfoEx(out_unaligned, IME_INFO_EX_KBD, &missing_hkl));
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, layout_subkey) == ERROR_SUCCESS);

    // Custom window for ImmSetActiveContextConsoleIME + ImmSystemHandler callbacks.
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = zero_reader_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroReaderImeClass";
    CHECK(RegisterClassW(&wc) != 0);

    HWND hwnd = CreateWindowExW(0, L"ZeroReaderImeClass", NULL, 0,
                                0, 0, 32, 32, HWND_MESSAGE, NULL, wc.hInstance, NULL);
    CHECK(hwnd != NULL);

    // Negative: invalid HWND fails.
    SetLastError(0);
    CHECK(!pImmSetActiveContextConsoleIME(NULL, TRUE));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // Positive: activation & deactivation dispatch WM_IME_SETCONTEXT.
    g_setctx_true = 0;
    g_setctx_false = 0;
    CHECK(pImmSetActiveContextConsoleIME(hwnd, TRUE));
    CHECK(g_setctx_true == 1);

    HIMC himc = pImmGetContext(hwnd);
    CHECK(himc != NULL);

    // ImmSystemHandler: IMS_COMPLETECOMPSTR completes active composition into GCS_RESULTSTR.
    const WCHAR comp_text[] = L"hello";
    CHECK(pImmSetCompositionStringW(himc, SCS_SETSTR, comp_text, 10, NULL, 0));
    CHECK(pImmGetCompositionStringW(himc, GCS_COMPSTR, NULL, 0) == 10);
    g_end_comp = 0;
    CHECK(pImmSystemHandler(himc, IMS_COMPLETECOMPSTR, 0) == 0);
    CHECK(g_end_comp >= 1);
    CHECK(pImmGetCompositionStringW(himc, GCS_COMPSTR, NULL, 0) == 0);
    CHECK(pImmGetCompositionStringW(himc, GCS_RESULTSTR, NULL, 0) == 10);
    WCHAR res_buf[16];
    memset(res_buf, 0, sizeof(res_buf));
    CHECK(pImmGetCompositionStringW(himc, GCS_RESULTSTR, res_buf, sizeof(res_buf)) == 10);
    CHECK(memcmp(res_buf, comp_text, 10) == 0);

    // ImmSystemHandler: IMS_SETLANGBAND / IMS_UNSETLANGBAND dispatch WM_USER+0x105 and return LRESULT.
    CHECK(pImmSystemHandler(himc, IMS_SETLANGBAND, 0) == 0);
    CHECK(pImmSystemHandler(himc, 0x999u, (LPARAM)hwnd) == 0);
    CHECK(pImmSystemHandler(himc, IMS_SETLANGBAND, (LPARAM)hwnd) == 0x1337);
    CHECK(pImmSystemHandler(himc, IMS_UNSETLANGBAND, (LPARAM)hwnd) == 0x1338);
    CHECK(g_langband_set == 1 && g_langband_unset == 1);
    CHECK(pImmSystemHandler(himc, IMS_SENDNOTIFICATION, 0) == 0);

    // Console deactivate & disabled-context rejection.
    CHECK(pImmSetActiveContextConsoleIME(hwnd, FALSE));
    CHECK(g_setctx_false == 1);
    HIMC prev = pImmAssociateContext(hwnd, NULL);
    CHECK(prev == himc);
    CHECK(!pImmSetActiveContextConsoleIME(hwnd, TRUE));
    CHECK(pImmAssociateContext(hwnd, prev) == NULL);

    // ImmPutImeMenuItemsIntoMappedFile: negative without mapping & bad header, positive with v1 mapping.
    CHECK(!pImmPutImeMenuItemsIntoMappedFile(NULL));
    CHECK(!pImmPutImeMenuItemsIntoMappedFile(himc));

    HANDLE hmap = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE,
                                     0, 0x20000, L"ImmMenuInfo");
    CHECK(hmap != NULL);
    BYTE *view = (BYTE *)MapViewOfFile(hmap, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    CHECK(view != NULL);

    IMEMENUINFO_W64 hdr;
    memset(&hdr, 0, sizeof(hdr));
    hdr.dwVersion = 2;
    hdr.dwBufferSize = 0x20000;
    hdr.dwType = 1;
    hdr.dwItemsOffset = 64;
    hdr.dwCount = 4;
    hdr.dwBitmapListOffset = 0xDEADu;
    memcpy(view, &hdr, sizeof(hdr));
    CHECK(!pImmPutImeMenuItemsIntoMappedFile(himc)); // wrong version

    hdr.dwVersion = 1;
    hdr.dwItemsOffset = 0x30000;
    memcpy(view, &hdr, sizeof(hdr));
    CHECK(!pImmPutImeMenuItemsIntoMappedFile(himc)); // out-of-bounds offset

    hdr.dwItemsOffset = 64;
    memcpy(view, &hdr, sizeof(hdr));
    CHECK(pImmPutImeMenuItemsIntoMappedFile(himc));
    IMEMENUINFO_W64 out_hdr;
    memcpy(&out_hdr, view, sizeof(out_hdr));
    CHECK(out_hdr.dwVersion == 1);
    CHECK(out_hdr.dwCount == 0);
    CHECK(out_hdr.dwBitmapListOffset == 0);
    CHECK(out_hdr.dwEndOffset == 64);

    CHECK(UnmapViewOfFile(view));
    CHECK(CloseHandle(hmap));
    CHECK(pImmReleaseContext(hwnd, himc));
    CHECK(DestroyWindow(hwnd));
    CHECK(UnregisterClassW(L"ZeroReaderImeClass", wc.hInstance));

    puts("PASS zero_reader");
    return 0;
}
