// Win64 guest verification for imm32.dll!CtfImmSetDefaultRemoteKeyboardLayout:
//   - All 10 retail MapHKLtoInBoxTip CJK IME HKLs produce exact REG_SZ CLSID
//     (78 bytes), REG_SZ Profile (78 bytes), and REG_DWORD KeyboardLayout
//     (MAKELONG(langid, langid), 4 bytes) under <hkey>\Software\Microsoft\CTF\RemoteSession
//     while preserving LastError.
//   - dw_hkl == 0 and non-inbox HKLs clear CLSID="", Profile="", KeyboardLayout=0.
//   - HKCU\Keyboard Layout\Preload "1" and Substitutes short-circuit matching
//     LANGIDs with FALSE without creating RemoteSession.
//   - (dw_hkl & 0x00FF0000) >= 0x00200000 bypasses the Preload LANGID check.
//   - HKEY_CURRENT_USER target and invalid/NULL/closed HKEY rejection.
//   - Withheld ImmRegisterClient / ImmPenAuxInput remain distinct exports (not called).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef BOOL    (WINAPI *PFN_CtfImmSetDefaultRemoteKeyboardLayout)(DWORD, HKEY);
typedef LSTATUS (WINAPI *PFN_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *PFN_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *PFN_RegQueryValueExW)(
    HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LSTATUS (WINAPI *PFN_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *PFN_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *PFN_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *PFN_RegCloseKey)(HKEY);
typedef LSTATUS (WINAPI *PFN_RegOverridePredefKey)(HKEY, HKEY);

typedef struct {
    DWORD hkl;
    const WCHAR *clsid;
    const WCHAR *profile;
} INBOX_TIP_CASE;

static const INBOX_TIP_CASE kInboxTips[10] = {
    { 0xE0080404u, L"{B115690A-EA02-48D5-A231-E3578D2FDF80}", L"{B2F9C502-1742-11D4-9790-0080C882687E}" },
    { 0xE0010404u, L"{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}", L"{761309DE-317A-11D4-9B5D-0080C882687E}" },
    { 0xE0090404u, L"{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}", L"{F3BA907A-6C7E-11D4-97FA-0080C882687E}" },
    { 0xE0020404u, L"{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}", L"{4BDF9F03-C7D3-11D4-B2AB-0080C882687E}" },
    { 0xE0030404u, L"{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}", L"{6024B45F-5C54-11D4-B921-0080C882687E}" },
    { 0xE00E0804u, L"{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}", L"{F3BA9077-6C7E-11D4-97FA-0080C882687E}" },
    { 0xE0060404u, L"{E429B25A-E5D3-4D1F-9BE3-0C608477E3A1}", L"{037B2C25-480C-4D7F-B027-D6CA6B69788A}" },
    { 0xE0050404u, L"{E429B25A-E5D3-4D1F-9BE3-0C608477E3A1}", L"{D38EFF65-AA46-4FD5-91A7-67845FB02F5B}" },
    { 0xE0010411u, L"{03B5835F-F03C-411B-9CE2-AA23E1171E36}", L"{A76C93D9-5523-4E90-AAFA-4DB112F9AC76}" },
    { 0xE0010412u, L"{A028AE76-01B1-46C2-99C4-ACD9858AE02F}", L"{B5FE1F02-D5F2-4445-9C03-C568F23C99A1}" },
};

static const WCHAR kIsoRoot[]        = L"Software\\PortFactoryTest\\ZeroClient469";
static const WCHAR kRemoteSession[]  = L"Software\\Microsoft\\CTF\\RemoteSession";
static const WCHAR kPreloadKey[]     = L"Keyboard Layout\\Preload";
static const WCHAR kSubstKey[]       = L"Keyboard Layout\\Substitutes";

static int set_hkcu_sz(
    PFN_RegCreateKeyExW pCreate,
    PFN_RegSetValueExW pSet,
    PFN_RegCloseKey pClose,
    const WCHAR *subkey,
    const WCHAR *name,
    const WCHAR *val
) {
    HKEY hk = NULL;
    DWORD disp = 0;
    if (pCreate(HKEY_CURRENT_USER, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    DWORD bytes = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    LSTATUS rc = pSet(hk, name, 0, REG_SZ, (const BYTE *)val, bytes);
    LSTATUS crc = pClose(hk);
    return rc == ERROR_SUCCESS && crc == ERROR_SUCCESS;
}

static int verify_remote_session(
    PFN_RegOpenKeyExW pOpen,
    PFN_RegQueryValueExW pQuery,
    PFN_RegCloseKey pClose,
    HKEY parent,
    const WCHAR *exp_clsid,
    const WCHAR *exp_profile,
    DWORD exp_kb
) {
    HKEY hk = NULL;
    if (pOpen(parent, kRemoteSession, 0, KEY_READ, &hk) != ERROR_SUCCESS || hk == NULL) {
        return 0;
    }

    WCHAR clsid[64];
    DWORD ty = 0;
    DWORD cb = sizeof(clsid);
    memset(clsid, 0xCC, sizeof(clsid));
    if (pQuery(hk, L"CLSID", NULL, &ty, (LPBYTE)clsid, &cb) != ERROR_SUCCESS
        || ty != REG_SZ
        || cb != (DWORD)((wcslen(exp_clsid) + 1u) * sizeof(WCHAR))
        || wcscmp(clsid, exp_clsid) != 0)
    {
        pClose(hk);
        return 0;
    }

    WCHAR profile[64];
    ty = 0;
    cb = sizeof(profile);
    memset(profile, 0xCC, sizeof(profile));
    if (pQuery(hk, L"Profile", NULL, &ty, (LPBYTE)profile, &cb) != ERROR_SUCCESS
        || ty != REG_SZ
        || cb != (DWORD)((wcslen(exp_profile) + 1u) * sizeof(WCHAR))
        || wcscmp(profile, exp_profile) != 0)
    {
        pClose(hk);
        return 0;
    }

    DWORD kb = 0xDEAD1234u;
    ty = 0;
    cb = sizeof(kb);
    if (pQuery(hk, L"KeyboardLayout", NULL, &ty, (LPBYTE)&kb, &cb) != ERROR_SUCCESS
        || ty != REG_DWORD
        || cb != sizeof(kb)
        || kb != exp_kb)
    {
        pClose(hk);
        return 0;
    }

    return pClose(hk) == ERROR_SUCCESS;
}

int main(void) {
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(imm != NULL && adv != NULL);

    PFN_CtfImmSetDefaultRemoteKeyboardLayout pSetRemote =
        (PFN_CtfImmSetDefaultRemoteKeyboardLayout)(void *)GetProcAddress(
            imm, "CtfImmSetDefaultRemoteKeyboardLayout");
    PFN_RegCreateKeyExW pRegCreateKeyExW =
        (PFN_RegCreateKeyExW)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    PFN_RegOpenKeyExW pRegOpenKeyExW =
        (PFN_RegOpenKeyExW)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    PFN_RegQueryValueExW pRegQueryValueExW =
        (PFN_RegQueryValueExW)(void *)GetProcAddress(adv, "RegQueryValueExW");
    PFN_RegSetValueExW pRegSetValueExW =
        (PFN_RegSetValueExW)(void *)GetProcAddress(adv, "RegSetValueExW");
    PFN_RegDeleteValueW pRegDeleteValueW =
        (PFN_RegDeleteValueW)(void *)GetProcAddress(adv, "RegDeleteValueW");
    PFN_RegDeleteTreeW pRegDeleteTreeW =
        (PFN_RegDeleteTreeW)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    PFN_RegCloseKey pRegCloseKey =
        (PFN_RegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");
    PFN_RegOverridePredefKey pRegOverridePredefKey =
        (PFN_RegOverridePredefKey)(void *)GetProcAddress(adv, "RegOverridePredefKey");

    CHECK(pSetRemote != NULL);
    CHECK(pRegCreateKeyExW && pRegOpenKeyExW && pRegQueryValueExW && pRegSetValueExW);
    CHECK(pRegDeleteValueW && pRegDeleteTreeW && pRegCloseKey && pRegOverridePredefKey);

    /* Withheld exports stay resolved as distinct thunks (not invoked). */
    FARPROC fp_reg_client = GetProcAddress(imm, "ImmRegisterClient");
    FARPROC fp_pen_aux = GetProcAddress(imm, "ImmPenAuxInput");
    CHECK(fp_reg_client != NULL && (void *)fp_reg_client != (void *)pSetRemote);
    CHECK(fp_pen_aux != NULL && (void *)fp_pen_aux != (void *)pSetRemote);

    /* Isolate HKCU via RegOverridePredefKey so guest registry stays clean. */
    pRegDeleteTreeW(HKEY_CURRENT_USER, kIsoRoot);
    HKEY h_iso = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, kIsoRoot, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_iso, &disp
    ) == ERROR_SUCCESS && h_iso != NULL);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, h_iso) == ERROR_SUCCESS);

    CHECK(set_hkcu_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, kPreloadKey, L"1", L"00000409"));

    HKEY h_target = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, L"TargetA", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_target, &disp
    ) == ERROR_SUCCESS && h_target != NULL);

    /* 1. All 10 inbox CJK TIP HKLs write exact CLSID, Profile, KeyboardLayout. */
    for (size_t i = 0; i < sizeof(kInboxTips) / sizeof(kInboxTips[0]); i++) {
        DWORD hkl = kInboxTips[i].hkl;
        DWORD lang = hkl & 0xFFFFu;
        DWORD exp_kb = (lang << 16) | lang;
        SetLastError(0x46900001u + (DWORD)i);
        CHECK(pSetRemote(hkl, h_target) == TRUE);
        CHECK(GetLastError() == 0x46900001u + (DWORD)i);
        CHECK(verify_remote_session(
            pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
            h_target, kInboxTips[i].clsid, kInboxTips[i].profile, exp_kb));
    }

    /* 2. dw_hkl == 0 clears values and returns TRUE preserving LastError. */
    SetLastError(0x46900020u);
    CHECK(pSetRemote(0u, h_target) == TRUE);
    CHECK(GetLastError() == 0x46900020u);
    CHECK(verify_remote_session(
        pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, h_target, L"", L"", 0u));

    /* 3. Non-inbox non-zero HKL clears previously stored values and returns TRUE. */
    CHECK(pSetRemote(0xE0010411u, h_target) == TRUE);
    CHECK(pSetRemote(0x04070407u, h_target) == TRUE);
    CHECK(verify_remote_session(
        pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, h_target, L"", L"", 0u));

    /* 4. Preload "1" matching LANGID short-circuits FALSE without creating RemoteSession. */
    CHECK(set_hkcu_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, kPreloadKey, L"1", L"00000411"));
    HKEY h_jp = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, L"TargetJp", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_jp, &disp
    ) == ERROR_SUCCESS && h_jp != NULL);
    SetLastError(0x46900030u);
    CHECK(pSetRemote(0xE0010411u, h_jp) == FALSE);
    CHECK(GetLastError() == 0x46900030u);
    HKEY h_probe = NULL;
    CHECK(pRegOpenKeyExW(h_jp, kRemoteSession, 0, KEY_READ, &h_probe) != ERROR_SUCCESS);

    /* High-byte >= 0x20 bypasses Preload match and clears RemoteSession. */
    CHECK(pSetRemote(0x00200411u, h_jp) == TRUE);
    CHECK(verify_remote_session(
        pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, h_jp, L"", L"", 0u));

    /* 5. Substitutes overrides Preload "1" effective LANGID (0x0409 -> 0x0412). */
    CHECK(set_hkcu_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, kPreloadKey, L"1", L"00000409"));
    CHECK(set_hkcu_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, kSubstKey, L"00000409", L"00000412"));
    HKEY h_kr = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, L"TargetKr", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_kr, &disp
    ) == ERROR_SUCCESS && h_kr != NULL);
    CHECK(pSetRemote(0xE0010412u, h_kr) == FALSE);
    CHECK(pRegOpenKeyExW(h_kr, kRemoteSession, 0, KEY_READ, &h_probe) != ERROR_SUCCESS);
    CHECK(pSetRemote(0xE0010411u, h_kr) == TRUE);
    CHECK(verify_remote_session(
        pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
        h_kr,
        L"{03B5835F-F03C-411B-9CE2-AA23E1171E36}",
        L"{A76C93D9-5523-4E90-AAFA-4DB112F9AC76}",
        0x04110411u));

    /* 6. Removing Substitute restores 0x0409 preload; direct HKEY_CURRENT_USER target works. */
    HKEY h_sub = NULL;
    CHECK(pRegOpenKeyExW(HKEY_CURRENT_USER, kSubstKey, 0, KEY_ALL_ACCESS, &h_sub) == ERROR_SUCCESS);
    CHECK(pRegDeleteValueW(h_sub, L"00000409") == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_sub) == ERROR_SUCCESS);
    CHECK(pSetRemote(0xE0010412u, HKEY_CURRENT_USER) == TRUE);
    CHECK(verify_remote_session(
        pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
        HKEY_CURRENT_USER,
        L"{A028AE76-01B1-46C2-99C4-ACD9858AE02F}",
        L"{B5FE1F02-D5F2-4445-9C03-C568F23C99A1}",
        0x04120412u));

    /* 7. Invalid / NULL / closed HKEY fail cleanly with FALSE. */
    CHECK(pSetRemote(0u, NULL) == FALSE);
    CHECK(pSetRemote(0xE0010411u, (HKEY)(ULONG_PTR)0x1234u) == FALSE);
    HKEY h_closed = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, L"TargetClosed", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_closed, &disp
    ) == ERROR_SUCCESS && h_closed != NULL);
    CHECK(pRegCloseKey(h_closed) == ERROR_SUCCESS);
    CHECK(pSetRemote(0xE0010411u, h_closed) == FALSE);

    /* Cleanup isolated HKCU and handles. */
    CHECK(pRegCloseKey(h_kr) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_jp) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_target) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, NULL) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_iso) == ERROR_SUCCESS);
    CHECK(pRegDeleteTreeW(HKEY_CURRENT_USER, kIsoRoot) == ERROR_SUCCESS);
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(imm));

    puts("PASS zero_client469");
    return 0;
}
