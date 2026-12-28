// Dynamic Win64 guest test for verified guest-local imm32.dll exports:
//   - CtfImmGetCompatibleKeyboardLayout (ord #22, RVA 0xc800 -> msctf 0x95140/0x97d60/0x100370)
//   - CtfImmAppCompatEnableIMEonProtectedCode (ord #17, RVA 0xc7e0)
// Cross-checks:
//   - Default/unregistered/plain-keyboard layouts return NULL without fabricating data
//   - Active registered keyboard TIP profiles resolve via retail 10-entry table (movsxd sign-extended)
//   - Disabled/inactive profiles return NULL; in-memory SubstituteKeyboardLayout and guest registry
//     SubstituteLayout take precedence over the compatibility table and sign-extend 32-bit HKLs
//   - Per-thread TEB+0x800 bit 0x4000 is set without clobbering unrelated bits, TLS slots, or LastError
//   - ImmGetIMEFileNameW/A (0x9599/0x10acb) return "CHxReadingStringIME.dll" (23) ONLY for the 3 exact
//     sign-extended HKLs (rejecting zero-extended values and other HKLs), with unaligned/truncation/
//     STRSAFE_MAX_CCH/null/read-only memory protection
//   - ImmIsIME (0x980e) returns TRUE for all 10 compatible TIP HKLs when bit 0x4000 is set
//   - Strict per-thread isolation (worker thread bit 0x4000 never leaks to main thread)
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define TEB_WIN32_CLIENT_INFO_OFF 0x800u
#define CI_APPCOMPAT_PROTECTED_IME (1ULL << 14)
#define TF_PROFILETYPE_INPUTPROCESSOR 1u

typedef HKL     (WINAPI *fn_CtfImmGetCompatibleKeyboardLayout)(HKL);
typedef VOID    (WINAPI *fn_CtfImmAppCompatEnableIMEonProtectedCode)(void);
typedef UINT    (WINAPI *fn_ImmGetIMEFileNameW)(HKL, LPWSTR, UINT);
typedef UINT    (WINAPI *fn_ImmGetIMEFileNameA)(HKL, LPSTR, UINT);
typedef BOOL    (WINAPI *fn_ImmIsIME)(HKL);
typedef HRESULT (WINAPI *fn_TF_CreateInputProcessorProfiles)(void **);
typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);

typedef struct {
    uint32_t d1;
    uint16_t d2;
    uint16_t d3;
    uint8_t  d4[8];
} TestGuid;
_Static_assert(sizeof(TestGuid) == 16, "GUID size");

static const TestGuid IID_ITF_IPP_MGR = {
    0x71C6E74Cu, 0x0F28u, 0x11D8u, {0xA8, 0x2A, 0x00, 0x06, 0x5B, 0x84, 0x43, 0x5C}
};
static const TestGuid CLSID_BOPOMOFO = {
    0xB115690Au, 0xEA02u, 0x48D5u, {0xA2, 0x31, 0xE3, 0x57, 0x8D, 0x2F, 0xDF, 0x80}
};
static const TestGuid PROF_BOPOMOFO = {
    0xB2F9C502u, 0x1742u, 0x11D4u, {0x97, 0x90, 0x00, 0x80, 0xC8, 0x82, 0x68, 0x7E}
};
static const TestGuid CLSID_PINYIN = {
    0x81D4E9C9u, 0x1D3Bu, 0x41BCu, {0x9E, 0x6C, 0x4B, 0x40, 0xBF, 0x79, 0xE3, 0x5E}
};
static const TestGuid PROF_PINYIN = {
    0xF3BA9077u, 0x6C7Eu, 0x11D4u, {0x97, 0xFA, 0x00, 0x80, 0xC8, 0x82, 0x68, 0x7E}
};
static const TestGuid CLSID_CUSTOM_314 = {
    0x31400011u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}
};
static const TestGuid PROF_CUSTOM_314 = {
    0x31400012u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}
};

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Register)(void *, const void *);
    HRESULT (WINAPI *Unregister)(void *, const void *);
    void   *AddLanguageProfile;
    void   *RemoveLanguageProfile;
    void   *EnumInputProcessorInfo;
    void   *GetDefaultLanguageProfile;
    void   *SetDefaultLanguageProfile;
    HRESULT (WINAPI *ActivateLanguageProfile)(void *, const void *, LANGID, const void *);
    void   *GetActiveLanguageProfile;
    void   *GetLanguageProfileDescription;
    void   *GetCurrentLanguage;
    void   *ChangeCurrentLanguage;
    void   *GetLanguageList;
    void   *EnumLanguageProfiles;
    HRESULT (WINAPI *EnableLanguageProfile)(void *, const void *, LANGID, const void *, BOOL);
    void   *IsEnabledLanguageProfile;
    void   *EnableLanguageProfileByDefault;
    HRESULT (WINAPI *SubstituteKeyboardLayout)(void *, const void *, LANGID, const void *, HKL);
} TfIppVtbl;
_Static_assert(sizeof(TfIppVtbl) == 21 * sizeof(void *), "ITfInputProcessorProfiles vtable size");

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    void   *ActivateProfile;
    HRESULT (WINAPI *DeactivateProfile)(void *, DWORD, LANGID, const void *, const void *, HKL, DWORD);
    void   *GetProfile;
    void   *EnumProfiles;
    void   *ReleaseInputProcessor;
    HRESULT (WINAPI *RegisterProfile)(void *, const void *, LANGID, const void *, const WCHAR *, ULONG, const WCHAR *, ULONG, ULONG, HKL, DWORD, BOOL, DWORD);
    HRESULT (WINAPI *UnregisterProfile)(void *, const void *, LANGID, const void *, DWORD);
    void   *GetActiveProfile;
} TfIppmVtbl;
_Static_assert(sizeof(TfIppmVtbl) == 11 * sizeof(void *), "ITfInputProcessorProfileMgr vtable size");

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
    fn_CtfImmAppCompatEnableIMEonProtectedCode pEnable;
    fn_ImmGetIMEFileNameW pGetW;
    fn_ImmGetIMEFileNameA pGetA;
    fn_ImmIsIME pIsIme;
    int ok;
} WORKER_CTX;

static DWORD WINAPI protected_code_worker(LPVOID param) {
    WORKER_CTX *c = (WORKER_CTX *)param;
    HKL hkl_bopo   = sign_extend_hkl(0xE0080404u);
    HKL hkl_quick  = sign_extend_hkl(0xE0090404u);
    HKL hkl_pinyin = sign_extend_hkl(0xE00E0804u);
    HKL hkl_jpn    = sign_extend_hkl(0xE0010411u);
    HKL hkl_kor    = sign_extend_hkl(0xE0010412u);

    if ((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) != 0) return 1;
    if (c->pIsIme(hkl_bopo) || c->pIsIme(hkl_jpn)) return 2;
    if (c->pGetW(hkl_bopo, NULL, 0) != 0u || c->pGetA(hkl_bopo, NULL, 0) != 0u) return 3;

    // Verify TEB+0x800 bit 0x4000 is ORed without clobbering unrelated bits, TLS, or LastError.
    const uint64_t sentinel_bit = 1ULL << 40;
    uint64_t before = read_teb_ci_flags();
    write_teb_ci_flags(before | sentinel_bit);

    DWORD tls_slot = TlsAlloc();
    if (tls_slot == TLS_OUT_OF_INDEXES) return 4;
    void *tls_marker = (void *)(uintptr_t)0x1234ABCDu;
    if (!TlsSetValue(tls_slot, tls_marker)) return 5;

    SetLastError(0x13572468u);
    c->pEnable();
    if (GetLastError() != 0x13572468u) return 6;

    uint64_t after = read_teb_ci_flags();
    if (after != (before | sentinel_bit | CI_APPCOMPAT_PROTECTED_IME)) return 7;
    if (TlsGetValue(tls_slot) != tls_marker) return 8;
    if (!TlsFree(tls_slot)) return 9;
    write_teb_ci_flags(after & ~sentinel_bit);

    // ImmIsIME returns TRUE for all 10 compatible TIP HKLs and FALSE for non-table HKLs.
    const uint32_t table_hkls[10] = {
        0xE0080404u, 0xE0010404u, 0xE0090404u, 0xE0020404u, 0xE0030404u,
        0xE00E0804u, 0xE0060404u, 0xE0050404u, 0xE0010411u, 0xE0010412u,
    };
    for (size_t i = 0; i < 10; i++) {
        if (!c->pIsIme(sign_extend_hkl(table_hkls[i]))) return 10 + (int)i;
    }
    if (c->pIsIme(NULL) || c->pIsIme((HKL)(uintptr_t)0x04090409u) || c->pIsIme(sign_extend_hkl(0xE0990404u))) {
        return 21;
    }

    // ImmGetIMEFileNameW/A match ONLY the 3 exact sign-extended HKLs.
    if (c->pGetW(hkl_bopo, NULL, 0) != 23u || c->pGetA(hkl_bopo, NULL, 0) != 23u) return 22;
    if (c->pGetW(hkl_quick, NULL, 0) != 23u || c->pGetA(hkl_quick, NULL, 0) != 23u) return 23;
    if (c->pGetW(hkl_pinyin, NULL, 0) != 23u || c->pGetA(hkl_pinyin, NULL, 0) != 23u) return 24;

    // Zero-extended 32-bit values and other table entries must NOT match ImmGetIMEFileNameW/A.
    HKL zext_bopo = (HKL)(uintptr_t)0xE0080404u;
    HKL zext_quick = (HKL)(uintptr_t)0xE0090404u;
    HKL zext_pinyin = (HKL)(uintptr_t)0xE00E0804u;
    if (c->pGetW(zext_bopo, NULL, 0) != 0u || c->pGetA(zext_bopo, NULL, 0) != 0u) return 25;
    if (c->pGetW(zext_quick, NULL, 0) != 0u || c->pGetA(zext_quick, NULL, 0) != 0u) return 26;
    if (c->pGetW(zext_pinyin, NULL, 0) != 0u || c->pGetA(zext_pinyin, NULL, 0) != 0u) return 27;
    if (c->pGetW(hkl_jpn, NULL, 0) != 0u || c->pGetA(hkl_jpn, NULL, 0) != 0u) return 28;
    if (c->pGetW(hkl_kor, NULL, 0) != 0u || c->pGetA(hkl_kor, NULL, 0) != 0u) return 29;

    // Unaligned buffers, truncation, exact fit, and STRSAFE_MAX_CCH overflow (Wide).
    BYTE raw[96];
    WCHAR copy_w[32];
    memset(raw, 0xCC, sizeof(raw));
    LPWSTR unw = (LPWSTR)(void *)(raw + 1);
    if (c->pGetW(hkl_bopo, unw, 0) != 23u) return 30;
    for (size_t i = 0; i < sizeof(raw); i++) {
        if (raw[i] != 0xCC) return 31;
    }

    if (c->pGetW(hkl_bopo, unw, 1) != 0u) return 32;
    if (raw[0] != 0xCC || raw[1] != 0 || raw[2] != 0 || raw[3] != 0xCC) return 33;

    memset(raw, 0xCC, sizeof(raw));
    if (c->pGetW(hkl_quick, unw, 6) != 5u) return 34;
    memcpy(copy_w, unw, 6 * sizeof(WCHAR));
    if (raw[0] != 0xCC || wcscmp(copy_w, L"CHxRe") != 0 || raw[1 + 6 * sizeof(WCHAR)] != 0xCC) return 35;

    memset(raw, 0xCC, sizeof(raw));
    if (c->pGetW(hkl_pinyin, unw, 24) != 23u) return 36;
    memcpy(copy_w, unw, 24 * sizeof(WCHAR));
    if (raw[0] != 0xCC || wcscmp(copy_w, L"CHxReadingStringIME.dll") != 0 || raw[1 + 24 * sizeof(WCHAR)] != 0xCC) return 37;

    memset(raw, 0xEE, sizeof(raw));
    if (c->pGetW(hkl_bopo, unw, 0x80000000u) != 0u) return 38;
    if (raw[0] != 0xEE || raw[1] != 0 || raw[2] != 0 || raw[3] != 0xEE) return 39;

    // Unaligned buffers, truncation, exact fit, and STRSAFE_MAX_CCH overflow (ANSI).
    memset(raw, 0xBB, sizeof(raw));
    LPSTR una = (LPSTR)(void *)(raw + 1);
    if (c->pGetA(hkl_bopo, una, 0) != 23u) return 40;
    for (size_t i = 0; i < sizeof(raw); i++) {
        if (raw[i] != 0xBB) return 41;
    }

    if (c->pGetA(hkl_bopo, una, 1) != 0u || raw[0] != 0xBB || raw[1] != 0 || raw[2] != 0xBB) return 42;

    memset(raw, 0xBB, sizeof(raw));
    if (c->pGetA(hkl_quick, una, 6) != 5u) return 43;
    if (raw[0] != 0xBB || memcmp(raw + 1, "CHxRe\0", 6) != 0 || raw[7] != 0xBB) return 44;

    memset(raw, 0xBB, sizeof(raw));
    if (c->pGetA(hkl_pinyin, una, 24) != 23u) return 45;
    if (raw[0] != 0xBB || memcmp(raw + 1, "CHxReadingStringIME.dll\0", 24) != 0 || raw[25] != 0xBB) return 46;

    memset(raw, 0xDD, sizeof(raw));
    if (c->pGetA(hkl_bopo, una, 0x80000000u) != 0u || raw[0] != 0xDD || raw[1] != 0 || raw[2] != 0xDD) return 47;

    // Memory protection: NULL, low unmapped, and PAGE_READONLY buffers fail safely.
    if (c->pGetW(hkl_bopo, NULL, 16) != 0u || c->pGetA(hkl_bopo, NULL, 16) != 0u) return 48;
    if (c->pGetW(hkl_bopo, (LPWSTR)(uintptr_t)0x1000u, 16) != 0u) return 49;
    if (c->pGetA(hkl_bopo, (LPSTR)(uintptr_t)0x1000u, 16) != 0u) return 50;

    void *ro = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!ro) return 51;
    DWORD old_prot = 0;
    if (!VirtualProtect(ro, 4096, PAGE_READONLY, &old_prot)) return 52;
    if (c->pGetW(hkl_bopo, (LPWSTR)ro, 16) != 0u || c->pGetW(hkl_bopo, (LPWSTR)ro, 0x80000000u) != 0u) return 53;
    if (c->pGetA(hkl_bopo, (LPSTR)ro, 16) != 0u || c->pGetA(hkl_bopo, (LPSTR)ro, 0x80000000u) != 0u) return 54;
    if (!VirtualFree(ro, 0, MEM_RELEASE)) return 55;

    c->ok = 1;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    HMODULE ctf = LoadLibraryW(L"msctf.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && imm != NULL && ctf != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(imm) && is_port_builtin(ctf) && is_port_builtin(adv));

    GET(imm, fn_CtfImmGetCompatibleKeyboardLayout, CtfImmGetCompatibleKeyboardLayout);
    GET(imm, fn_CtfImmAppCompatEnableIMEonProtectedCode, CtfImmAppCompatEnableIMEonProtectedCode);
    GET(imm, fn_ImmGetIMEFileNameW, ImmGetIMEFileNameW);
    GET(imm, fn_ImmGetIMEFileNameA, ImmGetIMEFileNameA);
    GET(imm, fn_ImmIsIME, ImmIsIME);
    GET(ctf, fn_TF_CreateInputProcessorProfiles, TF_CreateInputProcessorProfiles);
    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegDeleteKeyW, RegDeleteKeyW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    // 1. CtfImmGetCompatibleKeyboardLayout defaults: NULL, built-in en-US keyboard layout,
    //    and unregistered languages all return NULL without disturbing LastError.
    SetLastError(0x24681357u);
    CHECK(pCtfImmGetCompatibleKeyboardLayout(NULL) == NULL);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04090409u) == NULL);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04040404u) == NULL);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x08040804u) == NULL);
    CHECK(GetLastError() == 0x24681357u);

    // 2. Active registered keyboard TIP profile resolution + in-memory SubstituteKeyboardLayout.
    void *ipp = NULL;
    CHECK(pTF_CreateInputProcessorProfiles(&ipp) == S_OK && ipp != NULL);
    const TfIppVtbl *ipp_vt = *(const TfIppVtbl *const *)ipp;
    void *mgr = NULL;
    CHECK(ipp_vt->QueryInterface(ipp, &IID_ITF_IPP_MGR, &mgr) == S_OK && mgr != NULL);
    const TfIppmVtbl *mgr_vt = *(const TfIppmVtbl *const *)mgr;

    const WCHAR *bopo_desc = L"Bopomofo Guest TIP";
    CHECK(mgr_vt->RegisterProfile(
        mgr, &CLSID_BOPOMOFO, 0x0404u, &PROF_BOPOMOFO,
        bopo_desc, (ULONG)wcslen(bopo_desc), NULL, 0, 0, NULL, 0, TRUE, 0
    ) == S_OK);
    // Inactive profile returns NULL.
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04040404u) == NULL);

    // Active enabled profile resolves through retail table with movsxd sign-extension.
    CHECK(ipp_vt->ActivateLanguageProfile(ipp, &CLSID_BOPOMOFO, 0x0404u, &PROF_BOPOMOFO) == S_OK);
    HKL expected_bopo = sign_extend_hkl(0xE0080404u);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04040404u) == expected_bopo);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x00000404u) == expected_bopo);
    CHECK(GetLastError() == 0x24681357u);

    // Disable -> NULL, re-enable -> sign-extended HKL.
    CHECK(ipp_vt->EnableLanguageProfile(ipp, &CLSID_BOPOMOFO, 0x0404u, &PROF_BOPOMOFO, FALSE) == S_OK);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04040404u) == NULL);
    CHECK(ipp_vt->EnableLanguageProfile(ipp, &CLSID_BOPOMOFO, 0x0404u, &PROF_BOPOMOFO, TRUE) == S_OK);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04040404u) == expected_bopo);

    // SubstituteKeyboardLayout overrides table and sign-extends 32-bit HKL values.
    CHECK(ipp_vt->SubstituteKeyboardLayout(ipp, &CLSID_BOPOMOFO, 0x0404u, &PROF_BOPOMOFO, (HKL)(uintptr_t)0xE0090404u) == S_OK);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04040404u) == sign_extend_hkl(0xE0090404u));
    CHECK(ipp_vt->SubstituteKeyboardLayout(ipp, &CLSID_BOPOMOFO, 0x0404u, &PROF_BOPOMOFO, (HKL)(uintptr_t)0x04090409u) == S_OK);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04040404u) == (HKL)(uintptr_t)0x04090409u);
    CHECK(ipp_vt->SubstituteKeyboardLayout(ipp, &CLSID_BOPOMOFO, 0x0404u, &PROF_BOPOMOFO, NULL) == S_OK);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04040404u) == expected_bopo);

    // Pinyin TIP on 0x0804 resolves independently to 0xFFFFFFFFE00E0804.
    const WCHAR *pinyin_desc = L"Pinyin Guest TIP";
    CHECK(mgr_vt->RegisterProfile(
        mgr, &CLSID_PINYIN, 0x0804u, &PROF_PINYIN,
        pinyin_desc, (ULONG)wcslen(pinyin_desc), NULL, 0, 0, NULL, 0, TRUE, 0
    ) == S_OK);
    CHECK(ipp_vt->ActivateLanguageProfile(ipp, &CLSID_PINYIN, 0x0804u, &PROF_PINYIN) == S_OK);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x08040804u) == sign_extend_hkl(0xE00E0804u));

    CHECK(mgr_vt->DeactivateProfile(mgr, TF_PROFILETYPE_INPUTPROCESSOR, 0x0404u, &CLSID_BOPOMOFO, &PROF_BOPOMOFO, NULL, 0) == S_OK);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x04040404u) == NULL);
    CHECK(mgr_vt->UnregisterProfile(mgr, &CLSID_BOPOMOFO, 0x0404u, &PROF_BOPOMOFO, 0) == S_OK);
    CHECK(ipp_vt->Unregister(ipp, &CLSID_BOPOMOFO) == S_OK);
    CHECK(mgr_vt->UnregisterProfile(mgr, &CLSID_PINYIN, 0x0804u, &PROF_PINYIN, 0) == S_OK);
    CHECK(ipp_vt->Unregister(ipp, &CLSID_PINYIN) == S_OK);

    // 3. Registry SubstituteLayout (retail msctf 0x97d60) for a non-table TIP on 0x040C.
    const WCHAR *custom_desc = L"Custom 314 TIP";
    CHECK(mgr_vt->RegisterProfile(
        mgr, &CLSID_CUSTOM_314, 0x040Cu, &PROF_CUSTOM_314,
        custom_desc, (ULONG)wcslen(custom_desc), NULL, 0, 0, NULL, 0, TRUE, 0
    ) == S_OK);
    CHECK(ipp_vt->ActivateLanguageProfile(ipp, &CLSID_CUSTOM_314, 0x040Cu, &PROF_CUSTOM_314) == S_OK);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x040C040Cu) == NULL);

    const WCHAR *reg_subkey =
        L"SOFTWARE\\Microsoft\\CTF\\TIP\\{31400011-1111-2222-3333-444455556666}"
        L"\\LanguageProfile\\0x0000040c\\{31400012-1111-2222-3333-444455556666}";
    HKEY hk = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, reg_subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, &disp) == 0);

    static const WCHAR bad_no_prefix[] = L"E0080404";
    CHECK(pRegSetValueExW(hk, L"SubstituteLayout", 0, REG_SZ, (const BYTE *)bad_no_prefix, sizeof(bad_no_prefix)) == 0);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x040C040Cu) == NULL);

    static const WCHAR zero_hex[] = L"0x00000000";
    CHECK(pRegSetValueExW(hk, L"SubstituteLayout", 0, REG_SZ, (const BYTE *)zero_hex, sizeof(zero_hex)) == 0);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x040C040Cu) == NULL);

    DWORD bad_dword = 0xE0080404u;
    CHECK(pRegSetValueExW(hk, L"SubstituteLayout", 0, REG_DWORD, (const BYTE *)&bad_dword, sizeof(bad_dword)) == 0);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x040C040Cu) == NULL);

    static const WCHAR neg_hex[] = L"0xE00E0804";
    CHECK(pRegSetValueExW(hk, L"SubstituteLayout", 0, REG_SZ, (const BYTE *)neg_hex, sizeof(neg_hex)) == 0);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x040C040Cu) == sign_extend_hkl(0xE00E0804u));

    static const WCHAR pos_hex[] = L"0X040C040C";
    CHECK(pRegSetValueExW(hk, L"SubstituteLayout", 0, REG_SZ, (const BYTE *)pos_hex, sizeof(pos_hex)) == 0);
    CHECK(pCtfImmGetCompatibleKeyboardLayout((HKL)(uintptr_t)0x040C040Cu) == (HKL)(uintptr_t)0x040C040Cu);

    CHECK(pRegDeleteValueW(hk, L"SubstituteLayout") == 0);
    CHECK(pRegCloseKey(hk) == 0);
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, reg_subkey) == 0);
    CHECK(mgr_vt->UnregisterProfile(mgr, &CLSID_CUSTOM_314, 0x040Cu, &PROF_CUSTOM_314, 0) == S_OK);
    CHECK(ipp_vt->Unregister(ipp, &CLSID_CUSTOM_314) == S_OK);
    mgr_vt->Release(mgr);
    ipp_vt->Release(ipp);

    // 4. Per-thread bit 0x4000 in worker thread + main-thread isolation.
    CHECK((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) == 0);
    CHECK(!pImmIsIME(sign_extend_hkl(0xE0080404u)));
    CHECK(pImmGetIMEFileNameW(sign_extend_hkl(0xE0080404u), NULL, 0) == 0u);
    CHECK(pImmGetIMEFileNameA(sign_extend_hkl(0xE0080404u), NULL, 0) == 0u);

    WORKER_CTX wctx;
    wctx.pEnable = pCtfImmAppCompatEnableIMEonProtectedCode;
    wctx.pGetW   = pImmGetIMEFileNameW;
    wctx.pGetA   = pImmGetIMEFileNameA;
    wctx.pIsIme  = pImmIsIME;
    wctx.ok      = 0;

    HANDLE th = CreateThread(NULL, 0, protected_code_worker, &wctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    DWORD exit_code = 99u;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u && wctx.ok == 1);
    CHECK(CloseHandle(th));

    // Main thread remains unaffected after worker thread enabled bit 0x4000.
    CHECK((read_teb_ci_flags() & CI_APPCOMPAT_PROTECTED_IME) == 0);
    CHECK(!pImmIsIME(sign_extend_hkl(0xE0080404u)));
    CHECK(pImmGetIMEFileNameW(sign_extend_hkl(0xE0080404u), NULL, 0) == 0u);
    CHECK(pImmGetIMEFileNameA(sign_extend_hkl(0xE0080404u), NULL, 0) == 0u);

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(ctf));
    CHECK(FreeLibrary(imm));

    puts("PASS zero_compat314");
    return 0;
}
