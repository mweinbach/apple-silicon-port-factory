// Run only in the project's isolated x64 guest. Guard catalog edits with
// its protocol catalog identity before creating a private scratch context.
// No built-in context, persistent policy, credential or key is modified.
#undef _WIN32_WINNT
#include "check.h"
#include <bcrypt.h>
#include <ncrypt.h>
#include <stddef.h>

#define BIND(dll, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p##name)
#define NOT_FOUND ((NTSTATUS)0xc0000225)
#define TOO_SMALL ((NTSTATUS)0xc0000023)
#define HASH BCRYPT_HASH_INTERFACE
#define HERE CRYPT_LOCAL, context
#define SHA HERE, HASH, L"SHA256"
_Static_assert(sizeof(CRYPT_PROPERTY_REF) == 24 && offsetof(CRYPT_PROPERTY_REF, pbValue) == 16, "property");

int main(void) {
    HMODULE b = LoadLibraryW(L"bcrypt.dll");
    HMODULE n = LoadLibraryW(L"ncrypt.dll");
    CHECK(b && n);
    SECURITY_STATUS(WINAPI * protocols)(DWORD *, NCryptProviderName **, DWORD) =
        (void *)GetProcAddress(n, "SslEnumProtocolProviders");
    SECURITY_STATUS(WINAPI * release)(void *) = (void *)GetProcAddress(n, "SslFreeBuffer");
    NCryptProviderName *catalog = NULL;
    DWORD count = 0;
    CHECK(protocols && release && !protocols(&count, &catalog, 0));
    CHECK(count == 1 && catalog && catalog->pszComment);
    CHECK(!wcscmp(catalog->pszComment, L"Schannel cipher suite metadata"));
    CHECK(!release(catalog));

    BIND(b, BCryptCreateContext);
    BIND(n, BCryptConfigureContext);
    BIND(b, BCryptQueryContextConfiguration);
    BIND(n, BCryptAddContextFunction);
    BIND(b, BCryptEnumContextFunctions);
    BIND(n, BCryptConfigureContextFunction);
    BIND(b, BCryptQueryContextFunctionConfiguration);
    BIND(n, BCryptEnumContextFunctionProviders);
    BIND(b, BCryptSetContextFunctionProperty);
    BIND(n, BCryptQueryContextFunctionProperty);
    BIND(b, BCryptResolveProviders);
    BIND(n, BCryptRemoveContextFunction);
    BIND(b, BCryptDeleteContext);
    BIND(n, BCryptFreeBuffer);

    // Windows SDK declarations missing from the bundled MinGW bcrypt.h.
    NTSTATUS(WINAPI * add_provider)(ULONG, LPCWSTR, ULONG, LPCWSTR, LPCWSTR, ULONG) =
        (void *)GetProcAddress(b, "BCryptAddContextFunctionProvider");
    NTSTATUS(WINAPI * remove_provider)(ULONG, LPCWSTR, ULONG, LPCWSTR, LPCWSTR) =
        (void *)GetProcAddress(n, "BCryptRemoveContextFunctionProvider");
    CHECK(add_provider && remove_provider);

    LPCWSTR context = L"GuestCngMetadataTest";
    CHECK(!pBCryptCreateContext(HERE, NULL));
    CRYPT_CONTEXT_CONFIG exclusive = {CRYPT_EXCLUSIVE, 0};
    CHECK(!pBCryptConfigureContext(HERE, &exclusive));
    PCRYPT_CONTEXT_CONFIG cfg = NULL;
    ULONG length = 0;
    CHECK(!pBCryptQueryContextConfiguration(HERE, &length, &cfg));
    CHECK(cfg && cfg->dwFlags == CRYPT_EXCLUSIVE && !cfg->dwReserved);
    pBCryptFreeBuffer(cfg);
    CHECK(!pBCryptAddContextFunction(HERE, HASH, L"SHA512", CRYPT_PRIORITY_BOTTOM));
    CHECK(!pBCryptAddContextFunction(SHA, CRYPT_PRIORITY_TOP));
    CRYPT_CONTEXT_FUNCTION_CONFIG options = {CRYPT_EXCLUSIVE, 0};
    CHECK(!pBCryptConfigureContextFunction(SHA, &options));
    PCRYPT_PROVIDER_REFS refs = NULL;
    CHECK(pBCryptResolveProviders(context, HASH, L"SHA256", NULL, CRYPT_UM, 0, &length, &refs) == NOT_FOUND);
    CHECK(!refs);
    CHECK(!add_provider(SHA, MS_PRIMITIVE_PROVIDER, CRYPT_PRIORITY_TOP));
    CHECK(!pBCryptAddContextFunction(SHA, CRYPT_PRIORITY_BOTTOM));
    PCRYPT_CONTEXT_FUNCTIONS functions = NULL;
    CHECK(!pBCryptEnumContextFunctions(HERE, HASH, &length, &functions));
    CHECK(functions && functions->cFunctions == 2);
    CHECK(!wcscmp(functions->rgpszFunctions[0], L"SHA512") &&
          !wcscmp(functions->rgpszFunctions[1], L"SHA256"));
    pBCryptFreeBuffer(functions);
    PCRYPT_CONTEXT_FUNCTION_CONFIG fn = NULL;
    CHECK(!pBCryptQueryContextFunctionConfiguration(SHA, &length, &fn));
    CHECK(fn && fn->dwFlags == CRYPT_EXCLUSIVE && !fn->dwReserved);
    pBCryptFreeBuffer(fn);
    PCRYPT_CONTEXT_FUNCTION_PROVIDERS providers = NULL;
    CHECK(!pBCryptEnumContextFunctionProviders(SHA, &length, &providers));
    CHECK(providers && providers->cProviders == 1 &&
          !wcscmp(providers->rgpszProviders[0], MS_PRIMITIVE_PROVIDER));
    pBCryptFreeBuffer(providers);

    BYTE expected[] = {9, 0, 8, 0xff, 7};
    BYTE input[sizeof(expected)];
    memcpy(input, expected, sizeof(expected));
    CHECK(!pBCryptSetContextFunctionProperty(SHA, L"AppTag", sizeof(input), input));
    memset(input, 0, sizeof(input));
    BYTE buf[7];
    memset(buf, 0x5a, sizeof(buf));
    PUCHAR out = buf + 1;
    length = 4;
    CHECK(pBCryptQueryContextFunctionProperty(SHA, L"apptag", &length, &out) == TOO_SMALL);
    CHECK(length == sizeof(expected) && out == buf + 1 && out[0] == 0x5a);
    CHECK(!pBCryptQueryContextFunctionProperty(SHA, L"AppTag", &length, &out));
    CHECK(!memcmp(out, expected, sizeof(expected)) && buf[0] == 0x5a && buf[6] == 0x5a);
    CHECK(!pBCryptResolveProviders(context, 0, L"sha256", NULL, CRYPT_UM, 0, &length, &refs));
    CHECK(refs && refs->cProviders == 1 && refs->rgpProviders[0]->cProperties == 1);
    PCRYPT_PROPERTY_REF prop = refs->rgpProviders[0]->rgpProperties[0];
    CHECK(prop && prop->cbValue == sizeof(expected));
    CHECK(!remove_provider(SHA, MS_PRIMITIVE_PROVIDER));
    CHECK(!pBCryptRemoveContextFunction(SHA));
    CHECK(!pBCryptDeleteContext(HERE));
    cfg = NULL;
    CHECK(pBCryptQueryContextConfiguration(HERE, &length, &cfg) == NOT_FOUND);
    CHECK(!wcscmp(prop->pszProperty, L"AppTag") && !memcmp(prop->pbValue, expected, sizeof(expected)));
    pBCryptFreeBuffer(refs);
    CHECK(FreeLibrary(n) && FreeLibrary(b));
    puts("cng_contexts OK");
    puts("PASS cng_contexts");
    return 0;
}
