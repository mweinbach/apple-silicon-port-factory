// Verify bcrypt and ncrypt share handles, output sizes and provider registrations.
#undef _WIN32_WINNT
#include "check.h"
#include <bcrypt.h>

typedef NTSTATUS (WINAPI *register_fn)(LPCWSTR, ULONG, PCRYPT_PROVIDER_REG);
typedef NTSTATUS (WINAPI *unregister_fn)(LPCWSTR);
typedef NTSTATUS (WINAPI *kdf_fn)(BCRYPT_KEY_HANDLE, BCryptBufferDesc *, PUCHAR, ULONG, ULONG *, ULONG);
typedef NTSTATUS (WINAPI *capi_fn)(BCRYPT_HASH_HANDLE, BCRYPT_ALG_HANDLE, PUCHAR, ULONG, ULONG);
#define GET(lib, name) (__typeof__(&name))(void *)GetProcAddress(lib, #name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE b = LoadLibraryW(L"bcrypt.dll"), n = LoadLibraryW(L"ncrypt.dll");
    CHECK(b && n);
    kdf_fn derive = (kdf_fn)(void *)GetProcAddress(n, "BCryptKeyDerivation");
    capi_fn expand = (capi_fn)(void *)GetProcAddress(b, "BCryptDeriveKeyCapi");
    register_fn add = (register_fn)(void *)GetProcAddress(n, "BCryptRegisterProvider");
    unregister_fn remove_provider = (unregister_fn)(void *)GetProcAddress(b, "BCryptUnregisterProvider");
    __typeof__(&BCryptOpenAlgorithmProvider) open_alg = GET(b, BCryptOpenAlgorithmProvider);
    __typeof__(&BCryptCloseAlgorithmProvider) close_alg = GET(n, BCryptCloseAlgorithmProvider);
    __typeof__(&BCryptGenerateSymmetricKey) make_key = GET(b, BCryptGenerateSymmetricKey);
    __typeof__(&BCryptDestroyKey) destroy_key = GET(n, BCryptDestroyKey);
    __typeof__(&BCryptCreateHash) create_hash = GET(n, BCryptCreateHash);
    __typeof__(&BCryptHashData) hash = GET(b, BCryptHashData);
    __typeof__(&BCryptDestroyHash) destroy_hash = GET(b, BCryptDestroyHash);
    CHECK(derive && expand && add && remove_provider && open_alg && close_alg && make_key && destroy_key);
    CHECK(create_hash && hash && destroy_hash);
    PWSTR functions[] = {L"SHA1"};
    CRYPT_INTERFACE_REG hash_interface = {BCRYPT_HASH_INTERFACE, 0, 1, functions};
    PCRYPT_INTERFACE_REG entries[] = {&hash_interface};
    CRYPT_IMAGE_REG image = {L"bcryptprimitives.dll", 1, entries};
    CRYPT_PROVIDER_REG reg = {0, NULL, &image, NULL};
    LPCWSTR name = L"guest-local digest fixture";
    CHECK(add(name, 0, &reg) == 0);
    CHECK(add(name, 0, &reg) == (NTSTATUS)0xC0000035);
    BCRYPT_ALG_HANDLE alg = NULL;
    CHECK(open_alg(&alg, L"AES", name, 0) != 0 && !alg);
    CHECK(!open_alg(&alg, L"SHA1", name, 0));
    CHECK(!remove_provider(name));
    CHECK(remove_provider(name) == (NTSTATUS)0xC0000225);
    BCRYPT_HASH_HANDLE h = NULL;
    CHECK(!create_hash(alg, &h, NULL, 0, NULL, 0, 0));
    CHECK(!hash(h, (PUCHAR)"abcde", 5, 0));
    BYTE out[42];
    memset(out, 0xA5, sizeof(out));
    CHECK(expand(h, NULL, out + 1, 41, 0) != 0 && out[1] == 0xA5);
    CHECK(!expand(h, NULL, out + 1, 40, 0));
    CHECK(out[0] == 0xA5 && out[41] == 0xA5);
    CHECK(!memcmp(out + 1, "\x3f\xde\x2d\xf7\x4c\x9b\xc6\xf3\xde\x80\x05\x8c\xe8\x83\x37\xa4"
                         "\xbe\xdc\xc1\x48\x80\x54\x16\xf3\x12\x2d\x04\x99\xf3\xcb\xeb\xb6"
                         "\x6b\x9f\xe0\xa1\xf6\x44\x37\x31", 40));
    CHECK(expand(h, NULL, out + 1, 20, 0) == (NTSTATUS)0xC0000008);
    CHECK(!destroy_hash(h) && !close_alg(alg, 0));
    BCRYPT_KEY_HANDLE key = NULL;
    CHECK(!open_alg(&alg, L"PBKDF2", NULL, 0));
    CHECK(!make_key(alg, &key, NULL, 0, (PUCHAR)"password", 8, 0));
    ULONGLONG rounds = 2;
    BCryptBuffer params[] = {
        {sizeof(L"SHA1"), 0, L"SHA1"}, {4, 15, "salt"}, {4, 16, &rounds},
    };
    BCryptBufferDesc desc = {0, 3, params};
    ULONG used = 0xABCD;
    memset(out, 0xA5, sizeof(out));
    CHECK(derive(key, &desc, out + 1, 20, &used, 0) != 0);
    CHECK(used == 0xABCD && out[1] == 0xA5);
    params[2].cbBuffer = 8;
    CHECK(!derive(key, &desc, out + 1, 20, &used, 0));
    CHECK(used == 20 && out[0] == 0xA5 && out[21] == 0xA5);
    CHECK(!memcmp(out + 1, "\xea\x6c\x01\x4d\xc7\x2d\x6f\x8c\xcd\x1e\xd9\x2a\xce\x1d\x41\xf0\xd8\xde\x89\x57", 20));
    CHECK(!destroy_key(key) && !close_alg(alg, 0));
    puts("PASS crypto_kdf");
    return 0;
}
