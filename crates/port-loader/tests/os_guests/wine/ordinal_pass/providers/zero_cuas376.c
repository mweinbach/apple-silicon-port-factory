// Dynamic Win64 guest test for verified guest-local msctf.dll!TF_CUASAppFix
// (retail ord #44, RVA 0x950e0, parser 0x941d8, 21-entry table 0x100050).
// Cross-checks:
//   - NULL, low unmapped, PAGE_NOACCESS, guard-straddling unterminated, oversized,
//     empty, leading-space, non-space whitespace, and unknown tokens fail with
//     E_INVALIDARG without mutating TEB state or LastError
//   - All 20 unconsumed retail table entries (including exact retail spelling
//     "RecoverCoInitiailizeRefCountInImm32" and mixed supported+unsupported inputs)
//     fail atomically with E_NOTIMPL without enabling protected-code IME
//   - Supported "EnableIMEonProtectedCode" (exact, mixed-case, unaligned, trailing
//     spaces, repeated, adjacent concatenated, and flush against a PAGE_NOACCESS
//     guard page) returns S_OK and drives imm32!CtfImmAppCompatEnableIMEonProtectedCode
//     so TEB+0x800 bit 0x4000, ImmIsIME (10 compatible TIP HKLs), and
//     ImmGetIMEFileNameW/A ("CHxReadingStringIME.dll" for the 3 sign-extended HKLs)
//     observe genuine positive state with strict per-thread isolation
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define TEB_WIN32_CLIENT_INFO_OFF 0x800u
#define CI_APPCOMPAT_PROTECTED_IME (1ULL << 14)

typedef HRESULT (WINAPI *fn_TF_CUASAppFix)(LPCSTR);
typedef UINT    (WINAPI *fn_ImmGetIMEFileNameW)(HKL, LPWSTR, UINT);
typedef UINT    (WINAPI *fn_ImmGetIMEFileNameA)(HKL, LPSTR, UINT);
typedef BOOL    (WINAPI *fn_ImmIsIME)(HKL);

static HKL sign_extend_hkl(uint32_t v) {
    return (HKL)(intptr_t)(int32_t)v;
}

static uint64_t read_teb_ci_flags(void) {
    uint64_t v = 0;
    memcpy(&v, (const BYTE *)NtCurrentTeb() + TEB_WIN32_CLIENT_INFO_OFF, sizeof(v));
    return v;
}

static void write_teb_ci_flags(uint64_t v) {
    memcpy((BYTE *)NtCurrentTeb() + TEB_WIN32_CLIENT_INFO_OFF, &v, sizeof(v));
}

typedef struct {
    fn_TF_CUASAppFix pFix;
    fn_ImmGetIMEFileNameW pGetW;
    fn_ImmGetIMEFileNameA pGetA;
    fn_ImmIsIME pIsIme;
    int ok;
} WORKER_CTX;

static DWORD WINAPI worker_enable_and_verify(LPVOID param) {
    WORKER_CTX *c = (WORKER_CTX *)param;
    HKL hkl_bopo   = sign_extend_hkl(0xE0080404u);
    HKL hkl_quick  = sign_extend_hkl(0xE0090404u);
    HKL hkl_pinyin = sign_extend_hkl(0xE00E0804u);
    HKL hkl_jpn    = sign_extend_hkl(0xE0010411u);

    if ((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) != 0) return 1;
    if (c->pIsIme(hkl_bopo) || c->pIsIme(hkl_jpn)) return 2;
    if (c->pGetW(hkl_bopo, NULL, 0) != 0u || c->pGetA(hkl_bopo, NULL, 0) != 0u) return 3;

    // Preserve unrelated TEB+0x800 bit, TLS slot, and LastError across TF_CUASAppFix.
    const uint64_t sentinel_bit = 1ULL << 41;
    uint64_t before = read_teb_ci_flags();
    write_teb_ci_flags(before | sentinel_bit);

    DWORD tls_slot = TlsAlloc();
    if (tls_slot == TLS_OUT_OF_INDEXES) return 4;
    void *tls_marker = (void *)(uintptr_t)0x3760BEEFu;
    if (!TlsSetValue(tls_slot, tls_marker)) return 5;

    // Unaligned mixed-case buffer with trailing ASCII spaces and sentinel guard bytes.
    static const char fix_text[] = "eNaBlEiMeOnPrOtEcTeDcOdE   ";
    BYTE raw[48];
    memset(raw, 0xA5, sizeof(raw));
    memcpy(raw + 1, fix_text, sizeof(fix_text));

    SetLastError(0x13573760u);
    if (c->pFix((LPCSTR)(raw + 1)) != S_OK) return 6;
    if (GetLastError() != 0x13573760u) return 7;
    if (raw[0] != 0xA5 || raw[1 + sizeof(fix_text)] != 0xA5) return 8;

    uint64_t after = read_teb_ci_flags();
    if (after != (before | sentinel_bit | CI_APPCOMPAT_PROTECTED_IME)) return 9;
    if (TlsGetValue(tls_slot) != tls_marker) return 10;
    if (!TlsFree(tls_slot)) return 11;
    write_teb_ci_flags(after & ~sentinel_bit);

    // Real imm32/compat314 consumers: ImmIsIME matches all 10 compatible TIP HKLs.
    const uint32_t table_hkls[10] = {
        0xE0080404u, 0xE0010404u, 0xE0090404u, 0xE0020404u, 0xE0030404u,
        0xE00E0804u, 0xE0060404u, 0xE0050404u, 0xE0010411u, 0xE0010412u,
    };
    for (size_t i = 0; i < 10; i++) {
        if (!c->pIsIme(sign_extend_hkl(table_hkls[i]))) return 20 + (int)i;
    }
    if (c->pIsIme(NULL) || c->pIsIme((HKL)(uintptr_t)0x04090409u) || c->pIsIme(sign_extend_hkl(0xE0990404u))) {
        return 31;
    }

    // ImmGetIMEFileNameW/A return "CHxReadingStringIME.dll" (23) ONLY for the 3 sign-extended HKLs.
    if (c->pGetW(hkl_bopo, NULL, 0) != 23u || c->pGetA(hkl_bopo, NULL, 0) != 23u) return 32;
    if (c->pGetW(hkl_quick, NULL, 0) != 23u || c->pGetA(hkl_quick, NULL, 0) != 23u) return 33;
    if (c->pGetW(hkl_pinyin, NULL, 0) != 23u || c->pGetA(hkl_pinyin, NULL, 0) != 23u) return 34;

    if (c->pGetW((HKL)(uintptr_t)0xE0080404u, NULL, 0) != 0u) return 35;
    if (c->pGetA((HKL)(uintptr_t)0xE0080404u, NULL, 0) != 0u) return 36;
    if (c->pGetW(hkl_jpn, NULL, 0) != 0u || c->pGetA(hkl_jpn, NULL, 0) != 0u) return 37;

    WCHAR wbuf[32];
    memset(wbuf, 0xCC, sizeof(wbuf));
    if (c->pGetW(hkl_bopo, wbuf, 32) != 23u) return 38;
    if (wcscmp(wbuf, L"CHxReadingStringIME.dll") != 0) return 39;

    char abuf[32];
    memset(abuf, 0xBB, sizeof(abuf));
    if (c->pGetA(hkl_pinyin, abuf, 32) != 23u) return 40;
    if (memcmp(abuf, "CHxReadingStringIME.dll\0", 24) != 0) return 41;

    // Repeated space-separated and adjacent concatenated tokens succeed idempotently.
    if (c->pFix("EnableIMEonProtectedCodeEnableIMEonProtectedCode") != S_OK) return 42;
    if (c->pFix("EnableIMEonProtectedCode  enableimeonprotectedcode ") != S_OK) return 43;

    c->ok = 1;
    return 0;
}

static DWORD WINAPI worker_guard_boundary(LPVOID param) {
    WORKER_CTX *c = (WORKER_CTX *)param;
    HKL hkl_bopo = sign_extend_hkl(0xE0080404u);

    // Starts clean even after worker 1 already enabled protected-code IME globally.
    if ((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) != 0) return 1;
    if (c->pIsIme(hkl_bopo)) return 2;

    // Unsupported flag must still return E_NOTIMPL and never leak bit 0x4000 onto this thread.
    if (c->pFix("COMLessCUAS") != E_NOTIMPL) return 3;
    if ((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) != 0) return 4;
    if (c->pIsIme(hkl_bopo)) return 5;

    // Valid NUL-terminated token flush against a PAGE_NOACCESS guard page succeeds cleanly.
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!pages) return 6;
    DWORD old_prot = 0;
    if (!VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old_prot)) {
        VirtualFree(pages, 0, MEM_RELEASE);
        return 7;
    }

    static const char tok_z[] = "EnableIMEonProtectedCode";
    BYTE *dst = pages + 0x4000 - sizeof(tok_z);
    memcpy(dst, tok_z, sizeof(tok_z));
    HRESULT hr = c->pFix((LPCSTR)dst);
    if (!VirtualFree(pages, 0, MEM_RELEASE)) return 8;
    if (hr != S_OK) return 9;

    if ((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) == 0) return 10;
    if (!c->pIsIme(hkl_bopo)) return 11;
    if (c->pGetA(hkl_bopo, NULL, 0) != 23u) return 12;

    c->ok = 1;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ctf = LoadLibraryW(L"msctf.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    CHECK(k32 != NULL && ctf != NULL && imm != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ctf) && is_port_builtin(imm));

    GET(ctf, fn_TF_CUASAppFix, TF_CUASAppFix);
    GET(imm, fn_ImmGetIMEFileNameW, ImmGetIMEFileNameW);
    GET(imm, fn_ImmGetIMEFileNameA, ImmGetIMEFileNameA);
    GET(imm, fn_ImmIsIME, ImmIsIME);

    HKL hkl_bopo = sign_extend_hkl(0xE0080404u);

    // 1. Main thread starts clean.
    CHECK((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) == 0);
    CHECK(!pImmIsIME(hkl_bopo));
    CHECK(pImmGetIMEFileNameW(hkl_bopo, NULL, 0) == 0u);
    CHECK(pImmGetIMEFileNameA(hkl_bopo, NULL, 0) == 0u);

    // 2. NULL, low unmapped, empty, leading-space, bad-delimiter, and unknown inputs fail with E_INVALIDARG.
    SetLastError(0x37601234u);
    CHECK(pTF_CUASAppFix(NULL) == E_INVALIDARG);
    CHECK(pTF_CUASAppFix((LPCSTR)(uintptr_t)0x1000u) == E_INVALIDARG);

    static const char *const invalid_inputs[] = {
        "",
        " ",
        "   ",
        " EnableIMEonProtectedCode",
        "EnableIMEonProtectedCode\t",
        "EnableIMEonProtectedCode\n",
        "EnableIMEonProtectedCode\r",
        "EnableIMEonProtectedCodeX",
        "EnableIMEonProtectedCode UnknownFix",
        "COMLessCUAS UnknownFix",
        "UnknownFix",
        "EnableIMEonProtectedCod",
        "RecoverCoInitializeRefCountInImm32",
    };
    for (size_t i = 0; i < sizeof(invalid_inputs) / sizeof(invalid_inputs[0]); i++) {
        CHECK(pTF_CUASAppFix(invalid_inputs[i]) == E_INVALIDARG);
    }

    // 3. All 20 unconsumed retail table entries fail atomically with E_NOTIMPL.
    static const char *const unsupported_flags[] = {
        "DelayFirstActivateKeyboardLayout",
        "COMLessCUAS",
        "ConvertReadingString",
        "ReverseIMEMessageForKorean",
        "DisableFallbackDocumentMgr",
        "RecoverCoInitiailizeRefCountInImm32",
        "IgnoreSetContextLPARAM",
        "NoResetStartCompositionForKorean",
        "AppendStringForSetComposition",
        "DisableDocFeedOnFallbackContext",
        "EnableCtfAssociateFocusAlways",
        "UseWMCHARForProgrammaticTextInsertion",
        "AllowContextToFocusIndirectRelation",
        "RetainCompositionOnFocusChange",
        "ModernChromeITextStoreACP",
        "MsctfApiCallLog",
        "Imm32ApiCallLog",
        "User32ApiCallLog",
        "CheckImmInputContext",
        "FallBackToTSF1IME",
    };
    for (size_t i = 0; i < sizeof(unsupported_flags) / sizeof(unsupported_flags[0]); i++) {
        CHECK(pTF_CUASAppFix(unsupported_flags[i]) == E_NOTIMPL);
    }
    CHECK(pTF_CUASAppFix("comlesscuas   ") == E_NOTIMPL);
    CHECK(pTF_CUASAppFix("EnableIMEonProtectedCode COMLessCUAS") == E_NOTIMPL);
    CHECK(pTF_CUASAppFix("COMLessCUAS EnableIMEonProtectedCode") == E_NOTIMPL);

    // 4. PAGE_NOACCESS, guard-straddling unterminated string, and >4096-byte string fail safely.
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old_prot) != 0);
    CHECK(pTF_CUASAppFix((LPCSTR)(pages + 0x4000)) == E_INVALIDARG);
    static const char raw_tok[] = "EnableIMEonProtectedCode";
    const size_t raw_tok_len = sizeof(raw_tok) - 1;
    memcpy(pages + 0x4000 - raw_tok_len, raw_tok, raw_tok_len);
    CHECK(pTF_CUASAppFix((LPCSTR)(pages + 0x4000 - raw_tok_len)) == E_INVALIDARG);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE) != 0);

    static char huge[4200];
    memset(huge, ' ', sizeof(huge) - 1);
    memcpy(huge, raw_tok, raw_tok_len);
    huge[sizeof(huge) - 1] = '\0';
    CHECK(pTF_CUASAppFix(huge) == E_INVALIDARG);

    // Confirm none of the failing calls mutated TEB+0x800 or LastError.
    CHECK(GetLastError() == 0x37601234u);
    CHECK((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) == 0);
    CHECK(!pImmIsIME(hkl_bopo));
    CHECK(pImmGetIMEFileNameW(hkl_bopo, NULL, 0) == 0u);
    CHECK(pImmGetIMEFileNameA(hkl_bopo, NULL, 0) == 0u);

    // 5. Worker 1 enables EnableIMEonProtectedCode and verifies imm32 consumers.
    WORKER_CTX w1;
    w1.pFix   = pTF_CUASAppFix;
    w1.pGetW  = pImmGetIMEFileNameW;
    w1.pGetA  = pImmGetIMEFileNameA;
    w1.pIsIme = pImmIsIME;
    w1.ok     = 0;

    HANDLE th1 = CreateThread(NULL, 0, worker_enable_and_verify, &w1, 0, NULL);
    CHECK(th1 != NULL);
    CHECK(WaitForSingleObject(th1, 5000) == WAIT_OBJECT_0);
    DWORD exit1 = 99u;
    CHECK(GetExitCodeThread(th1, &exit1) && exit1 == 0u && w1.ok == 1);
    CHECK(CloseHandle(th1));

    // Main thread remains unaffected after Worker 1 enabled bit 0x4000.
    CHECK((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) == 0);
    CHECK(!pImmIsIME(hkl_bopo));
    CHECK(pImmGetIMEFileNameW(hkl_bopo, NULL, 0) == 0u);
    CHECK(pImmGetIMEFileNameA(hkl_bopo, NULL, 0) == 0u);

    // 6. Worker 2 starts clean, rejects unsupported flags, and succeeds flush against a guard page.
    WORKER_CTX w2 = w1;
    w2.ok = 0;

    HANDLE th2 = CreateThread(NULL, 0, worker_guard_boundary, &w2, 0, NULL);
    CHECK(th2 != NULL);
    CHECK(WaitForSingleObject(th2, 5000) == WAIT_OBJECT_0);
    DWORD exit2 = 99u;
    CHECK(GetExitCodeThread(th2, &exit2) && exit2 == 0u && w2.ok == 1);
    CHECK(CloseHandle(th2));

    // Main thread is still unaffected.
    CHECK((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) == 0);
    CHECK(!pImmIsIME(hkl_bopo));

    CHECK(FreeLibrary(imm));
    CHECK(FreeLibrary(ctf));

    puts("PASS zero_cuas376");
    return 0;
}
