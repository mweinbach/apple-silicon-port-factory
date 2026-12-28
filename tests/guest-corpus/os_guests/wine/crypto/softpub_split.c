#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <wincrypt.h>
struct _CRYPT_PROVIDER_DATA;
#include <wintrust.h>
_Static_assert(offsetof(CRYPT_PROVIDER_DATA, padwTrustStepErrors) == 80, "64-bit pointer offset");
_Static_assert(offsetof(CRYPT_PROVIDER_DATA, cdwTrustStepErrors) == 72, "64-bit size offset");
_Static_assert(TRUSTERROR_STEP_FINAL_WVTINIT == 30 && TRUSTERROR_MAX_STEPS == 38, "WVT layout");
static int initialization(PFN_PROVIDER_INIT_CALL fn) {
    BYTE data[sizeof(CRYPT_PROVIDER_DATA) + 2];
    BYTE errors[sizeof(DWORD) * TRUSTERROR_MAX_STEPS + 2];
    WINTRUST_DATA wtd = {0};
    CRYPT_PROVIDER_DATA d = {0};
    memset(data, 0x79, sizeof(data));
    memset(errors, 0, sizeof(errors));
    PCRYPT_PROVIDER_DATA p = (void *)(data + 1);
    d.pWintrustData = &wtd;
    memcpy(data + 1, &d, sizeof(d));
    CHECK(fn(p) == S_FALSE);
    d.padwTrustStepErrors = (DWORD *)(errors + 1);
    memcpy(data + 1, &d, sizeof(d));
    CHECK(fn(p) == S_OK);
    d.cdwTrustStepErrors = 1;
    memcpy(data + 1, &d, sizeof(d));
    CHECK(fn(p) == S_OK);
    memset(errors, 0xba, sizeof(errors));
    CHECK(fn(p) == S_FALSE);
    memset(errors + 1 + sizeof(DWORD) * TRUSTERROR_STEP_FINAL_WVTINIT, 0, sizeof(DWORD));
    SetLastError(0x12ae);
    CHECK(fn(p) == S_OK && GetLastError() == 0x12ae);
    CHECK(!memcmp(data + 1, &d, sizeof(d)) && data[0] == 0x79 && data[sizeof(data) - 1] == 0x79);
    CHECK(errors[0] == 0xba && errors[sizeof(errors) - 1] == 0xba);
    return 0;
}
int main(void) {
    HMODULE w = LoadLibraryW(L"wintrust.dll"), p = LoadLibraryW(L"softpub.dll");
    HMODULE m = LoadLibraryW(L"mscat32.dll"), r = LoadLibraryW(L"sfc.dll"), o = LoadLibraryW(L"sfc_os.dll"),
            t = LoadLibraryW(L"tbs.dll");
    CHECK(w && p && m && r && o && t);
    CHECK(w != p && w != m && w != r && w != o && w != t && p != r && r != o);
    static const char *names[] = {"SoftpubDefCertInit", "SoftpubInitialize"};
    static const WORD slots[] = {4, 22};
    for (int i = 0; i < 2; ++i) {
        FARPROC donor = GetProcAddress(w, names[i]);
        FARPROC entry = GetProcAddress(p, MAKEINTRESOURCEA(slots[i]));
        CHECK(donor && entry && entry == GetProcAddress(p, names[i]));
        CHECK(initialization((PFN_PROVIDER_INIT_CALL)(void *)entry) == 0);
        CHECK(initialization((PFN_PROVIDER_INIT_CALL)(void *)donor) == 0);
        CHECK(!GetProcAddress(r, names[i]) && !GetProcAddress(o, names[i]));
        CHECK(!GetProcAddress(m, names[i]) && !GetProcAddress(t, names[i]));
    }
    FARPROC close = GetProcAddress(r, MAKEINTRESOURCEA(4));
    CHECK(close && close != GetProcAddress(p, MAKEINTRESOURCEA(4)));
    CHECK(!GetProcAddress(r, "SfcClose") && GetProcAddress(o, "SfcClose"));
    CHECK(!GetProcAddress(r, "#4"));
    FARPROC member = GetProcAddress(m, MAKEINTRESOURCEA(1));
    CHECK(member && member == GetProcAddress(m, "CryptCATVerifyMember"));
    CHECK(member != GetProcAddress(p, MAKEINTRESOURCEA(1)));
    CHECK(GetProcAddress(w, "WinVerifyTrust") && !GetProcAddress(m, "WinVerifyTrust"));
    CHECK(GetProcAddress(m, "CryptCATCatalogInfoFromContext") && GetProcAddress(m, "CryptCATOpen"));
    CHECK(GetProcAddress(r, "SfcIsFileProtected") && GetProcAddress(o, "SfcIsFileProtected"));
    CHECK(GetProcAddress(t, "Tbsi_GetDeviceInfo"));
    CHECK(!GetProcAddress(w, "SfcIsFileProtected") && !GetProcAddress(w, "Tbsi_GetDeviceInfo"));
    puts("PASS softpub_split");
    return 0;
}
