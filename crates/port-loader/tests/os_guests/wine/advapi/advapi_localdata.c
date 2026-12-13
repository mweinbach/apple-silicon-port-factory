// Caller-owned test buffers and the built-in guest catalog only.
#undef _WIN32_WINNT
#include "check.h"
#include <sddl.h>
#include <wincrypt.h>

#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)
typedef void(WINAPI *init_fn)(void *);
typedef void(WINAPI *update_fn)(void *, const BYTE *, ULONG);
typedef void(WINAPI *final_fn)(void *, BYTE *);
typedef LONG(WINAPI *memory_fn)(void *, ULONG, ULONG);
int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE csp = LoadLibraryW(L"cryptsp.dll");
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(adv && csp && nt);
    BIND(ConvertSecurityDescriptorToStringSecurityDescriptorA);
    BIND(ConvertSecurityDescriptorToStringSecurityDescriptorW);
    BIND(ConvertStringSecurityDescriptorToSecurityDescriptorA);
    BIND(ConvertStringSecurityDescriptorToSecurityDescriptorW);
    BIND(GetSecurityDescriptorDacl);
    BIND(IsValidSecurityDescriptor);
    BIND(LookupAccountNameA);
    BIND(LookupAccountSidW);
    BIND(LookupPrivilegeNameW);
    BIND(LookupPrivilegeValueA);
    BIND(CryptEnumProvidersW);
    BIND(CryptEnumProviderTypesA);
    BIND(CryptGetDefaultProviderW);
    BIND(CryptAcquireContextW);
    BIND(CryptContextAddRef);
    BIND(CryptReleaseContext);
    BIND(CryptCreateHash);
    BIND(CryptGetHashParam);
    BIND(CryptHashSessionKey);
    BIND(CryptImportKey);
    BIND(CryptDestroyKey);
    BIND(CryptDestroyHash);

    const char *source = "O:SYG:BAD:P(OA;CI;RP;12345678-9abc-def0-1234-56789abcdef0;;BU)S:(ML;;NWNR;;;HI)";
    PSECURITY_DESCRIPTOR descriptor = NULL;
    ULONG size = 0;
    CHECK(!pConvertStringSecurityDescriptorToSecurityDescriptorA("D:(A;;BAD;;;BU)", 1, &descriptor, &size));
    CHECK(!descriptor && size == 0 && GetLastError() == ERROR_INVALID_ACL);
    CHECK(pConvertStringSecurityDescriptorToSecurityDescriptorA(source, 1, &descriptor, &size));
    CHECK(pIsValidSecurityDescriptor(descriptor));
    BOOL present = FALSE, defaulted = TRUE;
    PACL acl = NULL;
    CHECK(pGetSecurityDescriptorDacl(descriptor, &present, &acl, &defaulted));
    CHECK(present && !defaulted && acl && acl->AclRevision == ACL_REVISION_DS && acl->AceCount == 1);
    char *text = NULL;
    WCHAR *wide = NULL;
    CHECK(pConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor, 1, 1, &wide, &size));
    CHECK(size == 5 && !wcscmp(wide, L"O:SY") && LocalFree(wide) == NULL);
    CHECK(pConvertSecurityDescriptorToStringSecurityDescriptorA(descriptor, 1, 15, &text, &size));
    CHECK(size == strlen(source) + 1 && !strcmp(text, source));
    CHECK(LocalFree(text) == NULL && LocalFree(descriptor) == NULL);
    CHECK(
        pConvertStringSecurityDescriptorToSecurityDescriptorW(L"D:NO_ACCESS_CONTROL", 1, &descriptor, &size));
    CHECK(size == 20 && pGetSecurityDescriptorDacl(descriptor, &present, &acl, &defaulted) && present &&
          !acl);
    CHECK(LocalFree(descriptor) == NULL);

    BYTE sid[18] = {0};
    char domainA[8];
    WCHAR name[40], domain[16];
    DWORD bytes = 0, chars = 0;
    SID_NAME_USE usage;
    CHECK(!pLookupAccountNameA(NULL, "BUILTIN\\Users", NULL, &bytes, NULL, &chars, &usage));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && bytes == 16 && chars == 8);
    CHECK(pLookupAccountNameA(NULL, "BUILTIN\\Users", sid + 1, &bytes, domainA, &chars, &usage));
    CHECK(!strcmp(domainA, "BUILTIN") && usage == SidTypeAlias && !sid[17]);
    DWORD nc = 40;
    chars = 16;
    CHECK(pLookupAccountSidW(NULL, sid + 1, name, &nc, domain, &chars, &usage));
    CHECK(nc == 5 && chars == 7 && !wcscmp(name, L"Users") && !wcscmp(domain, L"BUILTIN"));
    LUID luid = {0};
    CHECK(pLookupPrivilegeValueA(NULL, "SeChangeNotifyPrivilege", &luid));
    nc = 40;
    CHECK(pLookupPrivilegeNameW(NULL, &luid, name, &nc) && !wcscmp(name, L"SeChangeNotifyPrivilege"));

    init_fn shaInit = (void *)GetProcAddress(adv, "A_SHAInit");
    update_fn shaUpdate = (void *)GetProcAddress(nt, "A_SHAUpdate");
    final_fn shaFinal = (void *)GetProcAddress(adv, "A_SHAFinal");
    init_fn mdInit = (void *)GetProcAddress(adv, "MD4Init");
    update_fn mdUpdate = (void *)GetProcAddress(adv, "MD4Update");
    init_fn mdFinal = (void *)GetProcAddress(nt, "MD4Final");
    CHECK(shaInit && shaUpdate && shaFinal && mdInit && mdUpdate && mdFinal);
    BYTE ctx[118] = {0}, result[33] = {0};
    const BYTE sha[] = {0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e,
                        0x25, 0x71, 0x78, 0x50, 0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d};
    const BYTE md[] = {0xa4, 0x48, 0x01, 0x7a, 0xaf, 0x21, 0xd8, 0x52,
                       0x5f, 0xc1, 0x0a, 0xe8, 0x7a, 0xa6, 0x72, 0x9d};
    shaInit(ctx + 1);
    shaUpdate(ctx + 1, (const BYTE *)"abc", 3);
    shaFinal(ctx + 1, result + 1);
    CHECK(!memcmp(result + 1, sha, sizeof(sha)) && ctx[117] == 0);
    mdInit(ctx + 1);
    mdUpdate(ctx + 1, (const BYTE *)"abc", 3);
    mdFinal(ctx + 1);
    CHECK(!memcmp(ctx + 89, md, sizeof(md)));
    memory_fn protect = (void *)GetProcAddress(adv, "SystemFunction040");
    memory_fn recover = (void *)GetProcAddress(adv, "SystemFunction041");
    CHECK(protect && recover);
    BYTE block[16] = "synthetic data";
    CHECK(!protect(block, sizeof(block), 0) && memcmp(block, "synthetic data", 14));
    CHECK(!recover(block, sizeof(block), 0) && !memcmp(block, "synthetic data", 14));

    DWORD kind = 0;
    bytes = 0;
    CHECK(pCryptEnumProvidersW(0, NULL, 0, &kind, NULL, &bytes));
    WCHAR provider[128];
    CHECK(kind == 1 && bytes > 0 && bytes <= sizeof(provider));
    CHECK(pCryptEnumProvidersW(0, NULL, 0, &kind, provider, &bytes));
    CHECK(!wcscmp(provider, L"Microsoft Base Cryptographic Provider v1.0"));
    bytes = 0;
    CHECK(pCryptEnumProviderTypesA(0, NULL, 0, &kind, NULL, &bytes) && bytes > 1);
    bytes = sizeof(provider);
    CHECK(pCryptGetDefaultProviderW(PROV_RSA_AES, NULL, CRYPT_USER_DEFAULT, provider, &bytes));
    HCRYPTPROV prov = 0;
    CHECK(pCryptAcquireContextW(&prov, NULL, NULL, PROV_RSA_AES, CRYPT_VERIFYCONTEXT));
    CHECK(pCryptContextAddRef(prov, NULL, 0));
    __typeof__(&CryptReleaseContext) releaseOther = (void *)GetProcAddress(csp, "CryptReleaseContext");
    CHECK(releaseOther && releaseOther(prov, 0));
    HCRYPTKEY key = 0;
    HCRYPTHASH hash = 0;
    BYTE sample[28] = {PLAINTEXTKEYBLOB, CUR_BLOB_VERSION, 0, 0, 0x0e, 0x66, 0, 0, 16};
    for (int i = 0; i < 16; i++)
        sample[12 + i] = (BYTE)i;
    CHECK(pCryptImportKey(prov, sample, sizeof(sample), 0, 0, &key));
    CHECK(pCryptCreateHash(prov, CALG_SHA_256, 0, 0, &hash));
    CHECK(pCryptHashSessionKey(hash, key, 0));
    bytes = 32;
    const BYTE expected[] = {0x1f, 0x91, 0x92, 0x96, 0xba, 0xf1, 0x08, 0x02, 0xbb, 0x97, 0x83,
                             0x85, 0x1d, 0x94, 0x8b, 0xf3, 0xc0, 0x48, 0xce, 0xbc, 0xf6, 0xbe,
                             0xc5, 0x18, 0xdb, 0x89, 0x8b, 0x29, 0x38, 0xfc, 0x2f, 0x20};
    CHECK(pCryptGetHashParam(hash, HP_HASHVAL, result, &bytes, 0) && bytes == 32 &&
          !memcmp(result, expected, 32));
    CHECK(pCryptDestroyHash(hash) && pCryptDestroyKey(key) && pCryptReleaseContext(prov, 0));
    CHECK(!pCryptContextAddRef(prov, NULL, 0));
    puts("PASS advapi_localdata");
    return 0;
}
