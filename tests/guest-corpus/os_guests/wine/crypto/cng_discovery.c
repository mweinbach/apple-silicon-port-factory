// Read only the guest CNG catalogs and the metadata of one opened algorithm.
// No credential, key, certificate or remote endpoint is needed.
#undef _WIN32_WINNT
#include "check.h"
#include <bcrypt.h>
#include <ncrypt.h>
#include <stddef.h>

#define BIND(dll, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p##name)
#define TOO_SMALL ((NTSTATUS)0xc0000023)
#define NOT_FOUND ((NTSTATUS)0xc0000225)

_Static_assert(sizeof(CRYPT_CONTEXTS) == 16 && offsetof(CRYPT_CONTEXTS, rgpszContexts) == 8, "contexts");
_Static_assert(sizeof(CRYPT_CONTEXT_FUNCTION_CONFIG) == 8, "config");
_Static_assert(sizeof(CRYPT_PROVIDER_REG) == 32 && offsetof(CRYPT_PROVIDER_REG, pUM) == 16, "registration");
_Static_assert(sizeof(CRYPT_IMAGE_REG) == 24 && offsetof(CRYPT_IMAGE_REG, rgpInterfaces) == 16, "image");
_Static_assert(sizeof(CRYPT_INTERFACE_REG) == 24 && offsetof(CRYPT_INTERFACE_REG, rgpszFunctions) == 16,
               "interface");
_Static_assert(sizeof(CRYPT_PROVIDER_REF) == 56 && offsetof(CRYPT_PROVIDER_REF, pUM) == 40,
               "provider reference");
_Static_assert(sizeof(CRYPT_IMAGE_REF) == 16, "image reference");

typedef struct primitive_table {
    BCRYPT_INTERFACE_VERSION version;
    NTSTATUS(WINAPI *open)(BCRYPT_ALG_HANDLE *, LPCWSTR, ULONG);
    __typeof__(&BCryptGetProperty) get;
    __typeof__(&BCryptSetProperty) set;
    __typeof__(&BCryptCloseAlgorithmProvider) close;
} primitive_table;

static int contains(ULONG count, PWSTR *names, LPCWSTR wanted) {
    for (ULONG i = 0; i < count; i++)
        if (names[i] && !wcscmp(names[i], wanted))
            return 1;
    return 0;
}

// sslprovider.h is absent in the bundled MinGW SDK. These fields and argument
// widths follow the Windows SDK NCRYPT_SSL_CIPHER_SUITE and Ssl* declarations.
typedef struct suite_info {
    DWORD protocol, suite, base;
    WCHAR name[64], cipher[64];
    DWORD bits, block;
    WCHAR hash[64];
    DWORD hash_bits;
    WCHAR exchange[64];
    DWORD min_exchange, max_exchange;
    WCHAR certificate[64];
    DWORD key_type;
} suite_info;
_Static_assert(sizeof(suite_info) == 676 && offsetof(suite_info, key_type) == 672, "suite");
#define SSL_BIND(name, ...)                                                        \
    SECURITY_STATUS(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(n, #name); \
    CHECK(name != NULL)

static int inspect_suites(HMODULE n, const CRYPT_CONTEXT_FUNCTIONS *expected) {
    SSL_BIND(SslEnumProtocolProviders, DWORD *, NCryptProviderName **, DWORD);
    SSL_BIND(SslOpenProvider, NCRYPT_PROV_HANDLE *, LPCWSTR, DWORD);
    SSL_BIND(SslEnumCipherSuites, NCRYPT_PROV_HANDLE, NCRYPT_KEY_HANDLE, suite_info **, void **, DWORD);
    SSL_BIND(SslLookupCipherSuiteInfo, NCRYPT_PROV_HANDLE, DWORD, DWORD, DWORD, suite_info *, DWORD);
    SSL_BIND(SslGetCipherSuitePRFHashAlgorithm, NCRYPT_PROV_HANDLE, DWORD, DWORD, DWORD, WCHAR *, DWORD);
    SSL_BIND(SslFreeBuffer, void *);
    SSL_BIND(SslFreeObject, NCRYPT_HANDLE, DWORD);
    SSL_BIND(SslIncrementProviderReferenceCount, NCRYPT_PROV_HANDLE);
    SSL_BIND(SslDecrementProviderReferenceCount, NCRYPT_PROV_HANDLE);
    DWORD count = 0;
    NCryptProviderName *providers = NULL;
    CHECK(!SslEnumProtocolProviders(&count, &providers, 0));
    CHECK(count == 1 && providers && providers[0].pszName);
    NCRYPT_PROV_HANDLE handle = 0;
    CHECK(!SslOpenProvider(&handle, providers[0].pszName, 0) && handle);
    CHECK(!SslFreeBuffer(providers));
    CHECK(!SslIncrementProviderReferenceCount(handle));
    CHECK(!SslDecrementProviderReferenceCount(handle));
    void *cursor = NULL;
    suite_info *row = NULL;
    for (ULONG i = 0; i < expected->cFunctions; ++i) {
        CHECK(!SslEnumCipherSuites(handle, 0, &row, &cursor, 0));
        CHECK(row && cursor && !wcscmp(row->name, expected->rgpszFunctions[i]));
        CHECK(row->protocol == 0x303 || row->protocol == 0x304);
        BYTE raw[sizeof(suite_info) + 2];
        memset(raw, 0x5a, sizeof(raw));
        CHECK(!SslLookupCipherSuiteInfo(handle, row->protocol, row->suite, 0, (void *)(raw + 1), 0));
        CHECK(!memcmp(raw + 1, row, sizeof(*row)) && raw[0] == 0x5a && raw[sizeof(raw) - 1] == 0x5a);
        WCHAR hash[64];
        CHECK(!SslGetCipherSuitePRFHashAlgorithm(handle, row->protocol, row->suite, 0, hash, 0));
        CHECK(!row->hash[0] && !row->hash_bits);
        CHECK(!wcscmp(hash, L"SHA256") || !wcscmp(hash, L"SHA384"));
        if (row->protocol == 0x303)
            CHECK(!wcscmp(row->exchange, L"ECDH"));
        CHECK(!SslFreeBuffer(row));
    }
    CHECK(SslEnumCipherSuites(handle, 0, &row, &cursor, 0) == (SECURITY_STATUS)0x8009002a);
    CHECK(!row && !SslFreeBuffer(cursor) && !SslFreeObject(handle, 0));
    return 0;
}

int main(void) {
    HMODULE b = LoadLibraryW(L"bcrypt.dll");
    HMODULE n = LoadLibraryW(L"ncrypt.dll");
    CHECK(b && n);
    BIND(b, BCryptEnumContexts);
    BIND(n, BCryptEnumContextFunctions);
    BIND(b, BCryptEnumContextFunctionProviders);
    BIND(n, BCryptQueryContextConfiguration);
    BIND(b, BCryptQueryContextFunctionConfiguration);
    BIND(n, BCryptQueryProviderRegistration);
    BIND(n, BCryptResolveProviders);
    BIND(b, BCryptFreeBuffer);

    ULONG size = 0;
    PCRYPT_CONTEXTS contexts = NULL;
    CHECK(!pBCryptEnumContexts(CRYPT_LOCAL, &size, &contexts));
    CHECK(contexts && contains(contexts->cContexts, contexts->rgpszContexts, CRYPT_DEFAULT_CONTEXT));
    CHECK(contains(contexts->cContexts, contexts->rgpszContexts, L"SSL"));
    pBCryptFreeBuffer(contexts);
    PCRYPT_CONTEXT_FUNCTIONS suites = NULL;
    CHECK(!pBCryptEnumContextFunctions(CRYPT_LOCAL, L"SSL", NCRYPT_SCHANNEL_INTERFACE, &size, &suites));
    CHECK(suites && contains(suites->cFunctions, suites->rgpszFunctions, L"TLS_AES_128_GCM_SHA256"));
    CHECK(!inspect_suites(n, suites));
    pBCryptFreeBuffer(suites);

    PCRYPT_CONTEXT_CONFIG cfg = NULL;
    CHECK(!pBCryptQueryContextConfiguration(CRYPT_LOCAL, CRYPT_DEFAULT_CONTEXT, &size, &cfg));
    CHECK(cfg && size == sizeof(*cfg) && !cfg->dwReserved);
    pBCryptFreeBuffer(cfg);
    BYTE storage[10];
    memset(storage, 0x5a, sizeof(storage));
    PCRYPT_CONTEXT_FUNCTION_CONFIG fn = (void *)(storage + 1);
    size = 7;
    CHECK(pBCryptQueryContextFunctionConfiguration(CRYPT_LOCAL, L"Default", BCRYPT_HASH_INTERFACE, L"SHA256",
                                                   &size, &fn) == TOO_SMALL);
    CHECK(size == 8 && storage[1] == 0x5a && storage[8] == 0x5a);
    CHECK(!pBCryptQueryContextFunctionConfiguration(CRYPT_LOCAL, L"Default", BCRYPT_HASH_INTERFACE, L"SHA256",
                                                    &size, &fn));
    CHECK((BYTE *)fn == storage + 1 && storage[0] == 0x5a && storage[9] == 0x5a);
    CHECK(!storage[1] && !storage[8]);

    PCRYPT_CONTEXT_FUNCTION_PROVIDERS names = NULL;
    CHECK(pBCryptEnumContextFunctionProviders(CRYPT_LOCAL, L"Default", BCRYPT_HASH_INTERFACE, L"AES", &size,
                                              &names) == NOT_FOUND);
    CHECK(!names);
    CHECK(!pBCryptEnumContextFunctionProviders(CRYPT_LOCAL, L"Default", BCRYPT_HASH_INTERFACE, L"sha256",
                                               &size, &names));
    CHECK(names && names->cProviders == 1 && !wcscmp(names->rgpszProviders[0], MS_PRIMITIVE_PROVIDER));
    PCRYPT_PROVIDER_REG reg = NULL;
    CHECK(!pBCryptQueryProviderRegistration(names->rgpszProviders[0], CRYPT_UM, BCRYPT_HASH_INTERFACE, &size,
                                            &reg));
    CHECK(reg && reg->pUM && !reg->pKM && reg->pUM->cInterfaces == 1);
    PCRYPT_INTERFACE_REG iface = reg->pUM->rgpInterfaces[0];
    CHECK(iface && iface->dwInterface == BCRYPT_HASH_INTERFACE);
    CHECK(contains(iface->cFunctions, iface->rgpszFunctions, L"SHA256"));

    PCRYPT_PROVIDER_REFS refs = NULL;
    ULONG required = 0;
    CHECK(!pBCryptResolveProviders(L"", 0, L"sha256", NULL, CRYPT_UM, 0, &required, NULL));
    CHECK(required > sizeof(CRYPT_PROVIDER_REFS));
    CHECK(!pBCryptResolveProviders(NULL, BCRYPT_HASH_INTERFACE, L"SHA256", names->rgpszProviders[0], CRYPT_UM,
                                   CRYPT_ALL_PROVIDERS, &size, &refs));
    CHECK(refs && refs->cProviders == 1 && size == required);
    PCRYPT_PROVIDER_REF ref = refs->rgpProviders[0];
    CHECK(ref && ref->dwInterface == BCRYPT_HASH_INTERFACE && !wcscmp(ref->pszFunction, L"SHA256"));
    CHECK(ref->pUM && !ref->pKM && !wcscmp(ref->pUM->pszImage, reg->pUM->pszImage));
    HMODULE image = LoadLibraryW(ref->pUM->pszImage);
    CHECK(image);
    NTSTATUS(WINAPI * get_interface)(LPCWSTR, LPCWSTR, const primitive_table **, ULONG) =
        (void *)GetProcAddress(image, "GetHashInterface");
    const primitive_table *table = NULL;
    CHECK(get_interface && !get_interface(ref->pszProvider, ref->pszFunction, &table, 0));
    CHECK(table && table->version.MajorVersion == 1 && table->version.MinorVersion == 0);
    pBCryptFreeBuffer(refs);
    pBCryptFreeBuffer(reg);
    pBCryptFreeBuffer(names);

    BCRYPT_ALG_HANDLE handle = NULL;
    CHECK(table->open(&handle, L"AES", 0) == NOT_FOUND && !handle);
    CHECK(!table->open(&handle, L"SHA256", 0) && handle);
    ULONG kind = 0;
    CHECK(!table->get(handle, BCRYPT_PRIMITIVE_TYPE, (PUCHAR)&kind, sizeof(kind), &size, 0));
    CHECK(kind == BCRYPT_HASH_INTERFACE && size == sizeof(kind));
    CHECK(!table->close(handle, 0));
    CHECK(FreeLibrary(image) && FreeLibrary(n) && FreeLibrary(b));
    puts("cng_discovery OK");
    puts("PASS cng_discovery");
    return 0;
}
