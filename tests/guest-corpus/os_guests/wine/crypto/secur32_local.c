/* Local SSPI discovery only. No credentials, connections or authentication. */
#define SECURITY_WIN32
#undef _WIN32_WINNT
#include "check.h"
#include <secext.h>

typedef BOOLEAN(WINAPI *NameA)(EXTENDED_NAME_FORMAT, LPSTR, PULONG);
typedef BOOLEAN(WINAPI *NameW)(EXTENDED_NAME_FORMAT, LPWSTR, PULONG);

int main(void) {
    HMODULE dll = LoadLibraryW(L"secur32.dll");
    CHECK(dll);
    ENUMERATE_SECURITY_PACKAGES_FN_A enumerate_a = (void *)GetProcAddress(dll, "EnumerateSecurityPackagesA");
    ENUMERATE_SECURITY_PACKAGES_FN_W enumerate_w = (void *)GetProcAddress(dll, "EnumerateSecurityPackagesW");
    INIT_SECURITY_INTERFACE_A init_a = (void *)GetProcAddress(dll, "InitSecurityInterfaceA");
    INIT_SECURITY_INTERFACE_W init_w = (void *)GetProcAddress(dll, "InitSecurityInterfaceW");
    NameA name_a = (void *)GetProcAddress(dll, "GetUserNameExA");
    NameW name_w = (void *)GetProcAddress(dll, "GetUserNameExW");
    CHECK(enumerate_a && enumerate_w && init_a && init_w && name_a && name_w);
    CHECK(GetProcAddress(dll, "SealMessage") && GetProcAddress(dll, "UnsealMessage"));

    VOID(WINAPI * release)(PVOID) = (void *)GetProcAddress(dll, "SspiLocalFree");
    CHECK(release);
    HLOCAL block = LocalAlloc(LMEM_MOVEABLE, 24);
    CHECK(block && LocalSize(block) == 24);
    release(block);
    CHECK(LocalFlags(block) == LMEM_INVALID_HANDLE);
    release(NULL);

    PSecurityFunctionTableA a = init_a();
    PSecurityFunctionTableW w = init_w();
    CHECK(a && w && a->EnumerateSecurityPackagesA && w->EnumerateSecurityPackagesW);
    ULONG count_a = 0, count_w = 0;
    PSecPkgInfoA list_a = NULL;
    PSecPkgInfoW list_w = NULL;
    CHECK(enumerate_a(&count_a, &list_a) == SEC_E_OK && count_a == 2 && list_a);
    CHECK(w->EnumerateSecurityPackagesW(&count_w, &list_w) == SEC_E_OK && count_w == count_a && list_w);
    CHECK(!strcmp(list_a[0].Name, "Microsoft Unified Security Protocol Provider"));
    CHECK(!wcscmp(list_w[1].Name, L"Schannel"));
    for (ULONG i = 0; i < count_a; ++i) {
        PSecPkgInfoA one_a = NULL;
        PSecPkgInfoW one_w = NULL;
        CHECK(a->QuerySecurityPackageInfoA(list_a[i].Name, &one_a) == SEC_E_OK && one_a);
        CHECK(w->QuerySecurityPackageInfoW(list_w[i].Name, &one_w) == SEC_E_OK && one_w);
        CHECK(one_a->wVersion == 1 && one_w->wRPCID == 14);
        CHECK(one_a->cbMaxToken == 16384 && one_w->cbMaxToken == 16384);
        CHECK(one_a->fCapabilities == list_w[i].fCapabilities);
        CHECK(!strcmp(one_a->Name, list_a[i].Name) && !wcscmp(one_w->Name, list_w[i].Name));
        CHECK(!strcmp(one_a->Comment, list_a[i].Comment));
        CHECK(!wcscmp(one_w->Comment, list_w[i].Comment));
        CHECK(one_a->Name != list_a[i].Name && one_w->Name != list_w[i].Name);
        CHECK(a->FreeContextBuffer(one_a) == SEC_E_OK);
        CHECK(w->FreeContextBuffer(one_w) == SEC_E_OK);
    }
    HMODULE provider = LoadLibraryW(L"schannel.dll");
    CHECK(provider);
    ENUMERATE_SECURITY_PACKAGES_FN_W provider_w =
        (void *)GetProcAddress(provider, "EnumerateSecurityPackagesW");
    CHECK(provider_w);
    ULONG n = 0;
    PSecPkgInfoW data = NULL;
    CHECK(provider_w(&n, &data) == SEC_E_OK && data && n == count_w);
    CHECK(data[0].fCapabilities == list_a[0].fCapabilities);
    CHECK((data[0].fCapabilities & SECPKG_FLAG_MUTUAL_AUTH) != 0);
    CHECK((data[0].fCapabilities & SECPKG_FLAG_LOGON) == 0);
    CHECK(!wcscmp(data[1].Comment, list_w[1].Comment));
    CHECK(w->FreeContextBuffer(data) == SEC_E_OK);

    CHECK(a->FreeContextBuffer(list_a) == SEC_E_OK);
    CHECK(w->FreeContextBuffer(list_w) == SEC_E_OK);
    list_a = NULL;
    list_w = NULL;
    CHECK(a->QuerySecurityPackageInfoA("MissingPackage", &list_a) == SEC_E_SECPKG_NOT_FOUND);
    CHECK(a->EnumerateSecurityPackagesA(&count_a, &list_a) == SEC_E_OK && count_a == 2);
    CHECK(enumerate_w(&count_w, &list_w) == SEC_E_OK && count_w == 2);
    CHECK(a->FreeContextBuffer(list_a) == SEC_E_OK);
    CHECK(w->FreeContextBuffer(list_w) == SEC_E_OK);

    char user_a[1024];
    WCHAR user_w[512];
    ULONG needed_a = 0, needed_w = 0;
    CHECK(!name_a(NameSamCompatible, NULL, &needed_a) && GetLastError() == ERROR_MORE_DATA);
    CHECK(!name_w(NameSamCompatible, NULL, &needed_w) && GetLastError() == ERROR_MORE_DATA);
    CHECK(needed_a > 1 && needed_a <= sizeof(user_a));
    CHECK(needed_w > 1 && needed_w <= sizeof(user_w) / sizeof(*user_w));
    user_a[0] = '!';
    user_w[0] = L'!';
    ULONG len_a = needed_a - 1, len_w = needed_w - 1;
    CHECK(!name_a(NameSamCompatible, user_a, &len_a) && user_a[0] == '!' && len_a == needed_a);
    CHECK(!name_w(NameSamCompatible, user_w, &len_w) && user_w[0] == L'!' && len_w == needed_w);
    CHECK(name_a(NameSamCompatible, user_a, &len_a) && len_a + 1 == needed_a);
    CHECK(name_w(NameSamCompatible, user_w, &len_w) && len_w + 1 == needed_w);
    CHECK(strlen(user_a) == len_a && strchr(user_a, '\\'));
    CHECK(wcslen(user_w) == len_w && wcschr(user_w, L'\\'));
    CHECK(!name_w(NameUserPrincipal, user_w, &len_w) && GetLastError() == ERROR_NONE_MAPPED);
    CHECK(!name_a((EXTENDED_NAME_FORMAT)4, user_a, &len_a) && GetLastError() == ERROR_INVALID_PARAMETER);
    puts("secur32 local discovery passed");
    puts("PASS secur32_local");
    return 0;
}
