// Exercise all provider tables through the translated Win64 call boundary.
// Only algorithm metadata is read. No keys, entropy or transport are needed.
#undef _WIN32_WINNT
#include "check.h"
#include <bcrypt.h>
#include <stddef.h>

#define NOT_FOUND ((NTSTATUS)0xc0000225)
#define INVALID_PARAMETER ((NTSTATUS)0xc000000d)
#define BIND(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

typedef struct provider_prefix {
    BCRYPT_INTERFACE_VERSION version;
    NTSTATUS(WINAPI *open)(BCRYPT_ALG_HANDLE *, LPCWSTR, ULONG);
    __typeof__(&BCryptGetProperty) get;
    __typeof__(&BCryptSetProperty) set;
    __typeof__(&BCryptCloseAlgorithmProvider) close;
} provider_prefix;
_Static_assert(offsetof(provider_prefix, open) == 8 && sizeof(provider_prefix) == 40, "SDK provider v1");
typedef NTSTATUS(WINAPI *interface_fn)(LPCWSTR, LPCWSTR, const provider_prefix **, ULONG);
typedef NTSTATUS(WINAPI *rng_fn)(LPCWSTR, const provider_prefix **, ULONG);

static int inspect_class(HMODULE b, HMODULE n, ULONG kind, const char *symbol) {
    BIND(n, BCryptQueryProviderRegistration);
    BIND(b, BCryptEnumContextFunctions);
    BIND(n, BCryptFreeBuffer);
    ULONG size = 0;
    PCRYPT_PROVIDER_REG provider = NULL;
    PCRYPT_CONTEXT_FUNCTIONS functions = NULL;
    CHECK(!pBCryptQueryProviderRegistration(MS_PRIMITIVE_PROVIDER, CRYPT_UM, kind, &size, &provider));
    CHECK(provider && provider->pUM && !provider->pKM && provider->pUM->cInterfaces == 1);
    CHECK(provider->pUM->rgpInterfaces && provider->pUM->rgpInterfaces[0]);
    PCRYPT_INTERFACE_REG reg = provider->pUM->rgpInterfaces[0];
    CHECK(reg->dwInterface == kind && reg->cFunctions && reg->rgpszFunctions);
    CHECK(!pBCryptEnumContextFunctions(CRYPT_LOCAL, CRYPT_DEFAULT_CONTEXT, kind, &size, &functions));
    CHECK(functions && functions->cFunctions == reg->cFunctions && functions->rgpszFunctions);
    HMODULE image = LoadLibraryW(provider->pUM->pszImage);
    CHECK(image);
    FARPROC entry = GetProcAddress(image, symbol);
    CHECK(entry);
    LPCWSTR wrong = (kind == BCRYPT_HASH_INTERFACE) ? L"AES" : L"SHA256";
    const provider_prefix *table = NULL;
    if (kind == BCRYPT_RNG_INTERFACE) {
        rng_fn get = (void *)entry;
        CHECK(get(MS_PRIMITIVE_PROVIDER, &table, 1) == INVALID_PARAMETER && !table);
        CHECK(!get(MS_PRIMITIVE_PROVIDER, &table, 0));
    } else {
        interface_fn get = (void *)entry;
        CHECK(get(MS_PRIMITIVE_PROVIDER, wrong, &table, 0) == NOT_FOUND && !table);
        CHECK(!get(MS_PRIMITIVE_PROVIDER, reg->rgpszFunctions[0], &table, 0));
    }
    CHECK(table && table->version.MajorVersion == 1 && !table->version.MinorVersion);
    CHECK(table->open && table->get && table->set && table->close);
    for (ULONG i = 0; i < reg->cFunctions; ++i)
        CHECK(!wcscmp(functions->rgpszFunctions[i], reg->rgpszFunctions[i]));
    pBCryptFreeBuffer(provider);
    BCRYPT_ALG_HANDLE handle = NULL;
    CHECK(table->open(&handle, wrong, 0) == NOT_FOUND && !handle);
    for (ULONG i = 0; i < functions->cFunctions; ++i) {
        LPCWSTR algorithm = functions->rgpszFunctions[i];
        CHECK(!table->open(&handle, algorithm, 0) && handle);
        BYTE output[6];
        memset(output, 0xa5, sizeof(output));
        CHECK(!table->get(handle, BCRYPT_PRIMITIVE_TYPE, output + 1, 4, &size, 0));
        ULONG actual = 0;
        memcpy(&actual, output + 1, sizeof(actual));
        CHECK(actual == kind && size == 4 && output[0] == 0xa5 && output[5] == 0xa5);
        WCHAR name[64];
        CHECK(!table->get(handle, BCRYPT_ALGORITHM_NAME, (PUCHAR)name, sizeof(name), &size, 0));
        CHECK(size == (wcslen(algorithm) + 1) * sizeof(WCHAR) && !wcscmp(name, algorithm));
        CHECK(!table->close(handle, 0));
        handle = NULL;
    }
    pBCryptFreeBuffer(functions);
    CHECK(FreeLibrary(image));
    return 0;
}

int main(void) {
    HMODULE b = LoadLibraryW(L"bcrypt.dll");
    HMODULE n = LoadLibraryW(L"ncrypt.dll");
    CHECK(b && n);
    CHECK(!inspect_class(b, n, BCRYPT_CIPHER_INTERFACE, "GetCipherInterface"));
    CHECK(!inspect_class(b, n, BCRYPT_HASH_INTERFACE, "GetHashInterface"));
    CHECK(!inspect_class(b, n, BCRYPT_ASYMMETRIC_ENCRYPTION_INTERFACE, "GetAsymmetricEncryptionInterface"));
    CHECK(!inspect_class(b, n, BCRYPT_SECRET_AGREEMENT_INTERFACE, "GetSecretAgreementInterface"));
    CHECK(!inspect_class(b, n, BCRYPT_SIGNATURE_INTERFACE, "GetSignatureInterface"));
    CHECK(!inspect_class(b, n, BCRYPT_RNG_INTERFACE, "GetRngInterface"));
    CHECK(FreeLibrary(n) && FreeLibrary(b));
    puts("cng_interfaces OK");
    puts("PASS cng_interfaces");
    return 0;
}
