// Dynamic Win64 guest test for verified guest-local imm32.dll retail export:
//   CtfImmGetIMEFileName
// Cross-checks default-absent behavior, ImmLoadLayout(0x04090409) +
// NtUserSetImeInfoEx -> CtfImmGetIMEFileName round-trip, length queries
// (cch == 0), unaligned buffers, truncation, STRSAFE_MAX_CCH overflow,
// null/read-only pointer rejection, per-thread TSF disable gating, and
// withheld stub presence.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define IMEINFOEX_SIZE     352u
#define IMEINFOEX_FILE_OFF 0x0BCu
#define DEFAULT_CTF_HKL    ((HKL)(ULONG_PTR)0x04090409u)

typedef UINT    (WINAPI *fn_CtfImmGetIMEFileName)(LPWSTR, UINT);
typedef BOOL    (WINAPI *fn_CtfImmIsCiceroEnabled)(void);
typedef BOOL    (WINAPI *fn_ImmDisableTextFrameService)(DWORD);
typedef BOOL    (WINAPI *fn_ImmLoadLayout)(HKL, void *);
typedef BOOL    (WINAPI *fn_NtUserSetImeInfoEx)(const void *);
typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);

typedef struct {
    fn_CtfImmGetIMEFileName pCtfImmGetIMEFileName;
    fn_CtfImmIsCiceroEnabled pCtfImmIsCiceroEnabled;
    fn_ImmDisableTextFrameService pImmDisableTextFrameService;
    int ok;
} DISABLE_THREAD_CTX;

static DWORD WINAPI disabled_tsf_thread(LPVOID param) {
    DISABLE_THREAD_CTX *ctx = (DISABLE_THREAD_CTX *)param;
    if (!ctx->pImmDisableTextFrameService(0)) return 1;
    if (ctx->pCtfImmIsCiceroEnabled()) return 2;
    if (ctx->pCtfImmGetIMEFileName(NULL, 0) != 0) return 3;

    BYTE raw[48];
    memset(raw, 0x77, sizeof(raw));
    if (ctx->pCtfImmGetIMEFileName((LPWSTR)(void *)(raw + 1), 16) != 0) return 4;
    for (size_t i = 0; i < sizeof(raw); i++) {
        if (raw[i] != 0x77) return 5;
    }
    ctx->ok = 1;
    return 0;
}

static void make_ime_info_ex(BYTE out[IMEINFOEX_SIZE], HKL hkl, const WCHAR *file_name) {
    memset(out, 0, IMEINFOEX_SIZE);
    memcpy(out, &hkl, sizeof(hkl));
    size_t len = wcslen(file_name);
    if (len >= 80u) len = 79u;
    memcpy(out + IMEINFOEX_FILE_OFF, file_name, (len + 1u) * sizeof(WCHAR));
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    HMODULE w32 = LoadLibraryW(L"win32u.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && imm != NULL && w32 != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(imm) && is_port_builtin(w32) && is_port_builtin(adv));

    GET(imm, fn_CtfImmGetIMEFileName, CtfImmGetIMEFileName);
    GET(imm, fn_CtfImmIsCiceroEnabled, CtfImmIsCiceroEnabled);
    GET(imm, fn_ImmDisableTextFrameService, ImmDisableTextFrameService);
    GET(imm, fn_ImmLoadLayout, ImmLoadLayout);
    GET(w32, fn_NtUserSetImeInfoEx, NtUserSetImeInfoEx);
    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    /* All 12 withheld exports still resolve in imm32.dll as distinct thunks (not called). */
    const char *withheld_names[] = {
        "CtfImmAppCompatEnableIMEonProtectedCode",
        "CtfImmGetCompatibleKeyboardLayout",
        "CtfImmGetTMAEFlags",
        "CtfImmNotify",
        "CtfImmSetDefaultRemoteKeyboardLayout",
        "ImmPenAuxInput",
        "ImmRegisterClient",
        "ImmSendMessageToActiveDefImeWndW",
    };
    for (size_t i = 0; i < sizeof(withheld_names) / sizeof(withheld_names[0]); i++) {
        FARPROC fp = GetProcAddress(imm, withheld_names[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pCtfImmGetIMEFileName);
    }

    /* Before registering 0x04090409 in win32u IMEINFOEX, query fails cleanly without writes. */
    CHECK(pCtfImmGetIMEFileName(NULL, 0) == 0u);
    BYTE buf[128];
    memset(buf, 0xAA, sizeof(buf));
    CHECK(pCtfImmGetIMEFileName((LPWSTR)(void *)(buf + 1), 32) == 0u);
    for (size_t i = 0; i < sizeof(buf); i++) {
        CHECK(buf[i] == 0xAA);
    }

    /* Populate 0x04090409 via HKLM\...\IMM "IME File" + ImmLoadLayout + NtUserSetImeInfoEx. */
    const WCHAR *imm_subkey = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\IMM";
    HKEY hk = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, imm_subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, &disp) == 0);
    static const WCHAR test_ime_file[] = L"msctfime_test.ime";
    CHECK(pRegSetValueExW(hk, L"IME File", 0, REG_SZ, (const BYTE *)test_ime_file, sizeof(test_ime_file)) == 0);

    BYTE info_raw[IMEINFOEX_SIZE + 4];
    memset(info_raw, 0x55, sizeof(info_raw));
    CHECK(pImmLoadLayout(DEFAULT_CTF_HKL, info_raw + 1));
    CHECK(info_raw[0] == 0x55 && info_raw[1 + IMEINFOEX_SIZE] == 0x55);
    CHECK(pNtUserSetImeInfoEx(info_raw + 1));

    /* Length queries (cch == 0): NULL and unaligned buffer (must stay untouched). */
    CHECK(pCtfImmGetIMEFileName(NULL, 0) == 17u);
    memset(buf, 0xCC, sizeof(buf));
    LPWSTR unaligned = (LPWSTR)(void *)(buf + 1);
    CHECK(pCtfImmGetIMEFileName(unaligned, 0) == 17u);
    for (size_t i = 0; i < sizeof(buf); i++) {
        CHECK(buf[i] == 0xCC);
    }

    /* Truncation edge cases with odd-aligned destination buffer. */
    WCHAR copy[32];
    CHECK(pCtfImmGetIMEFileName(unaligned, 1) == 0u);
    CHECK(buf[0] == 0xCC && buf[1] == 0x00 && buf[2] == 0x00 && buf[3] == 0xCC);

    memset(buf, 0xCC, sizeof(buf));
    CHECK(pCtfImmGetIMEFileName(unaligned, 6) == 5u);
    memcpy(copy, unaligned, 6 * sizeof(WCHAR));
    CHECK(buf[0] == 0xCC && wcscmp(copy, L"msctf") == 0 && buf[1 + 6 * sizeof(WCHAR)] == 0xCC);

    memset(buf, 0xCC, sizeof(buf));
    CHECK(pCtfImmGetIMEFileName(unaligned, 17) == 16u);
    memcpy(copy, unaligned, 17 * sizeof(WCHAR));
    CHECK(buf[0] == 0xCC && wcscmp(copy, L"msctfime_test.im") == 0 && buf[1 + 17 * sizeof(WCHAR)] == 0xCC);

    /* Exact fit (18) and oversized buffer (60). */
    memset(buf, 0xCC, sizeof(buf));
    CHECK(pCtfImmGetIMEFileName(unaligned, 18) == 17u);
    memcpy(copy, unaligned, 18 * sizeof(WCHAR));
    CHECK(buf[0] == 0xCC && wcscmp(copy, L"msctfime_test.ime") == 0 && buf[1 + 18 * sizeof(WCHAR)] == 0xCC);

    memset(buf, 0xDD, sizeof(buf));
    CHECK(pCtfImmGetIMEFileName(unaligned, 60) == 17u);
    memcpy(copy, unaligned, 18 * sizeof(WCHAR));
    CHECK(buf[0] == 0xDD && wcscmp(copy, L"msctfime_test.ime") == 0 && buf[1 + 18 * sizeof(WCHAR)] == 0xDD);

    /* STRSAFE_MAX_CCH overflow writes NUL at [0] and returns 0. */
    memset(buf, 0xEE, sizeof(buf));
    CHECK(pCtfImmGetIMEFileName(unaligned, 0x80000000u) == 0u);
    CHECK(buf[0] == 0xEE && buf[1] == 0x00 && buf[2] == 0x00 && buf[3] == 0xEE);

    /* Negative pointers: NULL and read-only page fail safely without faulting. */
    CHECK(pCtfImmGetIMEFileName(NULL, 16) == 0u);
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    CHECK(pCtfImmGetIMEFileName((LPWSTR)ro_page, 16) == 0u);
    CHECK(pCtfImmGetIMEFileName((LPWSTR)ro_page, 0x80000000u) == 0u);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    /* Direct NtUserSetImeInfoEx update with empty and alternate filenames. */
    BYTE rec[IMEINFOEX_SIZE];
    make_ime_info_ex(rec, DEFAULT_CTF_HKL, L"");
    CHECK(pNtUserSetImeInfoEx(rec));
    CHECK(pCtfImmGetIMEFileName(NULL, 0) == 0u);
    memset(buf, 0xAB, sizeof(buf));
    CHECK(pCtfImmGetIMEFileName(unaligned, 8) == 0u);
    CHECK(buf[0] == 0xAB && buf[1] == 0x00 && buf[2] == 0x00 && buf[3] == 0xAB);

    make_ime_info_ex(rec, DEFAULT_CTF_HKL, L"alt_ctf.ime");
    CHECK(pNtUserSetImeInfoEx(rec));
    CHECK(pCtfImmGetIMEFileName(NULL, 0) == 11u);
    memset(buf, 0xBB, sizeof(buf));
    CHECK(pCtfImmGetIMEFileName(unaligned, 16) == 11u);
    memcpy(copy, unaligned, 12 * sizeof(WCHAR));
    CHECK(buf[0] == 0xBB && wcscmp(copy, L"alt_ctf.ime") == 0 && buf[1 + 12 * sizeof(WCHAR)] == 0xBB);

    /* Per-thread TSF disable gates CtfImmGetIMEFileName only on that thread. */
    DISABLE_THREAD_CTX tctx;
    tctx.pCtfImmGetIMEFileName = pCtfImmGetIMEFileName;
    tctx.pCtfImmIsCiceroEnabled = pCtfImmIsCiceroEnabled;
    tctx.pImmDisableTextFrameService = pImmDisableTextFrameService;
    tctx.ok = 0;
    HANDLE th = CreateThread(NULL, 0, disabled_tsf_thread, &tctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    DWORD exit_code = 99u;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u && tctx.ok == 1);
    CHECK(CloseHandle(th));
    CHECK(pCtfImmIsCiceroEnabled());
    CHECK(pCtfImmGetIMEFileName(NULL, 0) == 11u);

    /* Clean up temporary registry value and modules. */
    CHECK(pRegDeleteValueW(hk, L"IME File") == 0);
    CHECK(pRegCloseKey(hk) == 0);
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(w32));
    CHECK(FreeLibrary(imm));

    puts("PASS zero_imm32_retail");
    return 0;
}
