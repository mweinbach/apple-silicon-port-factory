// Isolated x64 guest test only. Verify the runtime's local protocol catalog
// before creating a temporary guest context for CNG change notifications.
#undef _WIN32_WINNT
#include "check.h"
#include <bcrypt.h>
#include <ncrypt.h>

#define BIND(dll, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p##name)
#define INVALID_ARG ((NTSTATUS)0xc000000d)
#define NOT_FOUND ((NTSTATUS)0xc0000225)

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

    BIND(b, BCryptRegisterConfigChangeNotify);
    BIND(n, BCryptUnregisterConfigChangeNotify);
    BIND(n, BCryptCreateContext);
    BIND(b, BCryptAddContextFunction);
    BIND(n, BCryptDeleteContext);
    LPCWSTR ctx = L"GuestCngNotifyTest";
    HANDLE first = NULL, second = NULL, alias = NULL;
    CHECK(pBCryptRegisterConfigChangeNotify(NULL) == INVALID_ARG);
    CHECK(!pBCryptRegisterConfigChangeNotify(&first) && first);
    CHECK(!pBCryptRegisterConfigChangeNotify(&second) && second && first != second);
    CHECK(DuplicateHandle(GetCurrentProcess(), first, GetCurrentProcess(), &alias, 0, FALSE,
                          DUPLICATE_SAME_ACCESS));
    CHECK(pBCryptUnregisterConfigChangeNotify(alias) == INVALID_ARG);
    CHECK(WaitForSingleObject(first, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(second, 0) == WAIT_TIMEOUT);
    CHECK(!pBCryptCreateContext(CRYPT_LOCAL, ctx, NULL));
    CHECK(WaitForSingleObject(first, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(first, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(second, 0) == WAIT_OBJECT_0);
    CHECK(ResetEvent(first) && ResetEvent(second));
    CHECK(pBCryptAddContextFunction(CRYPT_LOCAL, ctx, BCRYPT_HASH_INTERFACE, L"AES", 0) == NOT_FOUND);
    CHECK(WaitForSingleObject(first, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(second, 0) == WAIT_TIMEOUT);
    CHECK(!pBCryptAddContextFunction(CRYPT_LOCAL, ctx, BCRYPT_HASH_INTERFACE, L"SHA256", 0));
    CHECK(WaitForSingleObject(first, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(second, 0) == WAIT_OBJECT_0);
    CHECK(ResetEvent(first) && ResetEvent(second));
    CHECK(!pBCryptUnregisterConfigChangeNotify(first));
    CHECK(pBCryptUnregisterConfigChangeNotify(first) == INVALID_ARG);
    CHECK(!pBCryptDeleteContext(CRYPT_LOCAL, ctx));
    CHECK(WaitForSingleObject(alias, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(second, 0) == WAIT_OBJECT_0);
    CHECK(!pBCryptUnregisterConfigChangeNotify(second));
    CHECK(CloseHandle(alias));
    CHECK(FreeLibrary(n) && FreeLibrary(b));
    puts("cng_notify OK");
    puts("PASS cng_notify");
    return 0;
}
