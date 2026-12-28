// Wine 12 dlls/softpub/softpub.spec and dlls/wintrust/tests/softpub.c
// provider callbacks. No certificate is installed or implicitly trusted.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <wincrypt.h>
struct _CRYPT_PROVIDER_DATA;
struct _CRYPT_PROVIDER_SGNR;
struct _CRYPT_PROVIDER_PRIVDATA;
#include <wintrust.h>
#include <softpub.h>

_Static_assert(sizeof(CRYPT_PROVIDER_FUNCTIONS) == 128, "provider table");
_Static_assert(sizeof(CRYPT_PROVIDER_DATA) == 224, "provider record");
_Static_assert(offsetof(CRYPT_PROVIDER_FUNCTIONS, pfnCertCheckPolicy) == 96, "check policy");
_Static_assert(offsetof(CRYPT_PROVIDER_DATA, pasSigners) == 128, "signers");

typedef HRESULT (WINAPI *Step)(PCRYPT_PROVIDER_DATA);
typedef BOOL (WINAPI *Load)(GUID *, PCRYPT_PROVIDER_FUNCTIONS);
typedef BOOL (WINAPI *Dialog)(HWND);
typedef HRESULT (WINAPI *Find)(void *, DWORD *, DWORD *, BYTE *, DWORD, LPCWSTR, DWORD);
static const struct { WORD slot; const char *name; DWORD error; } callbacks[] = {
    {1, "GenericChainCertificateTrust", TRUSTERROR_STEP_FINAL_CERTPROV},
    {2, "GenericChainFinalProv", TRUSTERROR_STEP_FINAL_POLICYPROV},
    {3, "HTTPSCertificateTrust", TRUSTERROR_STEP_FINAL_CERTPROV},
    {4, "SoftpubDefCertInit", 0},
    {10, "DriverCleanupPolicy", 0},
    {11, "DriverFinalPolicy", TRUSTERROR_STEP_FINAL_POLICYPROV},
    {12, "DriverInitializePolicy", 0},
    {13, "FindCertsByIssuer", 0},
    {14, "HTTPSFinalProv", TRUSTERROR_STEP_FINAL_POLICYPROV},
    {15, "OfficeCleanupPolicy", 0},
    {16, "OfficeInitializePolicy", 0},
    {17, "OpenPersonalTrustDBDialog", 0},
    {18, "SoftpubAuthenticode", TRUSTERROR_STEP_FINAL_POLICYPROV},
    {19, "SoftpubCheckCert", 0},
    {20, "SoftpubCleanup", 0},
    {21, "SoftpubDumpStructure", 0},
    {22, "SoftpubInitialize", 0},
    {23, "SoftpubLoadMessage", TRUSTERROR_STEP_FINAL_OBJPROV},
    {24, "SoftpubLoadSignature", TRUSTERROR_STEP_FINAL_SIGPROV},
};

static int check_callback(FARPROC proc, WORD ordinal, DWORD failure) {
    BYTE bytes[sizeof(CRYPT_PROVIDER_DATA) + 2];
    BYTE errors[TRUSTERROR_MAX_STEPS * sizeof(DWORD) + 2];
    CRYPT_PROVIDER_DATA d = {0};
    PCRYPT_PROVIDER_DATA p = (void *)(bytes + 1);
    WINTRUST_DATA wtd = {0};
    wtd.cbStruct = sizeof(wtd);
    d.cbStruct = sizeof(d);
    d.pWintrustData = &wtd;
    d.cdwTrustStepErrors = TRUSTERROR_MAX_STEPS;
    d.padwTrustStepErrors = (DWORD *)(errors + 1);
    memset(bytes, 0x7a, sizeof(bytes));
    memcpy(bytes + 1, &d, sizeof(d));
    memset(errors, 0, sizeof(errors));
    errors[0] = errors[sizeof(errors) - 1] = 0x8c;
    if (ordinal == 13) {
        DWORD size = 0x4711, count = 0x1324;
        CHECK(((Find)proc)(NULL, &size, &count, NULL, 0, NULL, 0) == E_INVALIDARG);
        CHECK(size == 0x4711 && count == 0x1324);
    } else if (ordinal == 17) {
        CHECK(!((Dialog)proc)(NULL) && GetLastError() == ERROR_CANCELLED);
    } else if (ordinal == 19) {
        CHECK(!((PFN_PROVIDER_CERTCHKPOLICY_CALL)proc)(p, 0, FALSE, 0));
    } else {
        CHECK(((Step)proc)(p) == (failure ? S_FALSE : S_OK));
        if (failure) {
            DWORD code;
            memcpy(&code, errors + 1 + failure * sizeof(code), sizeof(code));
            CHECK(code != 0);
            memset(errors + 1 + failure * sizeof(code), 0, sizeof(code));
            d.cdwTrustStepErrors = failure;
            memcpy(bytes + 1, &d, sizeof(d));
            CHECK(((Step)proc)(p) == S_FALSE);
        }
    }
    for (size_t i = 1; i + 1 < sizeof(errors); ++i) CHECK(errors[i] == 0);
    CHECK(errors[0] == 0x8c && errors[sizeof(errors) - 1] == 0x8c);
    CHECK(bytes[0] == 0x7a && bytes[sizeof(bytes) - 1] == 0x7a);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE legacy = LoadLibraryA("softpub.dll"), trust = LoadLibraryA("wintrust.dll");
    CHECK(legacy && trust);
    for (size_t i = 0; i < sizeof(callbacks) / sizeof(callbacks[0]); ++i) {
        WORD slot = callbacks[i].slot;
        FARPROC ordinal = GetProcAddress(legacy, MAKEINTRESOURCEA(slot));
        FARPROC named = GetProcAddress(legacy, callbacks[i].name);
        FARPROC owner = GetProcAddress(trust, callbacks[i].name);
        CHECK(ordinal && named && owner && ordinal == named);
        CHECK(!check_callback(ordinal, slot, callbacks[i].error));
        CHECK(!check_callback(owner, slot, callbacks[i].error));
    }
    Load load = (Load)GetProcAddress(trust, "WintrustLoadFunctionPointers");
    Step valid = (Step)GetProcAddress(trust, "WTHelperCertCheckValidSignature");
    GUID id = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    CRYPT_PROVIDER_FUNCTIONS f = {0};
    CHECK(load && valid && !load(&id, &f));
    CHECK(!f.pfnAlloc && !f.pfnFinalPolicy);
    f.cbStruct = sizeof(f);
    CHECK(load(&id, &f));
    CHECK(f.pfnAlloc && f.pfnFree && f.pfnAddSgnr2Chain && f.pfnAddPrivData2Chain);
    CHECK(f.pfnInitialize && f.pfnObjectTrust && f.pfnSignatureTrust && f.pfnCertificateTrust);
    CHECK(f.pfnCertCheckPolicy && f.pfnFinalPolicy && f.pfnCleanupPolicy);
    CHECK(!f.pfnTestFinalPolicy && !f.psUIpfns);
    BYTE *buf = f.pfnAlloc(15);
    CHECK(buf && !buf[0] && !buf[14]);
    buf[14] = 1;
    f.pfnFree(buf);
    CRYPT_PROVIDER_DATA data = {0};
    CRYPT_PROVIDER_SGNR signer = {0};
    CRYPT_PROVIDER_PRIVDATA priv = {0};
    WINTRUST_DATA wtd = {0};
    DWORD errors[TRUSTERROR_MAX_STEPS] = {0};
    data.cbStruct = sizeof(data);
    data.psPfns = &f;
    data.pWintrustData = &wtd;
    data.pgActionID = &id;
    data.cdwTrustStepErrors = TRUSTERROR_MAX_STEPS;
    data.padwTrustStepErrors = errors;
    signer.cbStruct = sizeof(signer);
    priv.cbStruct = sizeof(priv);
    priv.gProviderID = id;
    CHECK(f.pfnInitialize(&data) == S_OK);
    CHECK(!f.pfnAddSgnr2Chain(&data, TRUE, 0, &signer));
    CHECK(!data.csSigners && !data.pasSigners);
    CHECK(f.pfnAddSgnr2Chain(&data, FALSE, 0, &signer));
    CHECK(data.csSigners == 1 && data.pasSigners && data.pasSigners->cbStruct == sizeof(signer));
    CHECK(f.pfnAddPrivData2Chain(&data, &priv));
    priv.cbProvData = 23;
    CHECK(f.pfnAddPrivData2Chain(&data, &priv));
    CHECK(data.csProvPrivData == 1 && data.pasProvPrivData->cbProvData == 23);
    CHECK(FAILED(valid(&data)));
    CHECK(f.pfnFinalPolicy(&data) == S_FALSE && errors[TRUSTERROR_STEP_FINAL_POLICYPROV]);
    CHECK(f.pfnCleanupPolicy(&data) == S_OK);
    CHECK(!data.pasSigners && !data.csSigners && !data.csProvPrivData && !data.pasProvPrivData);
    puts("PASS trust_softpub");
    return 0;
}
