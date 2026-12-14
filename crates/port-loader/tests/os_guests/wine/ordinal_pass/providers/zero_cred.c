#undef _WIN32_WINNT
#include "check.h"
#include <wincred.h>

#define LOAD(dll, name) __typeof__(&name) p##name = (void *)GetProcAddress(dll, #name); CHECK(p##name)

int main(void) {
    HMODULE adv = LoadLibraryA("advapi32.dll"), sec = LoadLibraryA("sechost.dll");
    CHECK(adv && sec && is_port_builtin(adv));
    LOAD(adv, CredFree);
    LOAD(adv, CredWriteA);
    LOAD(adv, CredDeleteA);
    LOAD(adv, CredReadDomainCredentialsA);
    LOAD(sec, CredFindBestCredentialA);
    LOAD(sec, CredFindBestCredentialW);
    LOAD(sec, CredGetTargetInfoA);
    LOAD(sec, CredGetTargetInfoW);
    CREDENTIALA rec = {0};
    rec.TargetName = "Unit-Generic";
    rec.Persist = CRED_PERSIST_SESSION;
    rec.Type = CRED_TYPE_GENERIC;
    BYTE payload[] = {1, 0, 3};
    rec.CredentialBlob = payload;
    rec.CredentialBlobSize = sizeof(payload);
    CHECK(pCredWriteA(&rec, 0));
    PCREDENTIALA a = NULL;
    CHECK(pCredFindBestCredentialA("unit-generic", 1, 0, &a));
    CHECK(a && !strcmp(a->TargetName, rec.TargetName));
    pCredFree(a);
    BYTE slot[10] = {0};
    PCREDENTIALW w;
    CHECK(pCredFindBestCredentialW(L"UNIT-GENERIC", 1, 0, (PCREDENTIALW *)(slot+1)));
    memcpy(&w, slot+1, sizeof(w));
    CHECK(w && w->CredentialBlobSize == 3 && !memcmp(w->CredentialBlob, payload, 3));
    pCredFree(w);
    CHECK(pCredDeleteA(rec.TargetName, 1, 0));
    CHECK(!pCredFindBestCredentialA(rec.TargetName, 1, 0, &a) && GetLastError() == ERROR_NOT_FOUND);

    CREDENTIAL_TARGET_INFORMATIONA info = {0}, *cached;
    PCREDENTIAL_TARGET_INFORMATIONW wcached;
    _Static_assert(sizeof(info) == 72, "target layout");
    info.TargetName = "Target";
    info.DnsServerName = "target.test";
    info.PackageName = "UnitPkg";
    DWORD kind = CRED_TYPE_DOMAIN_PASSWORD;
    info.CredTypeCount = 1;
    info.CredTypes = &kind;
    DWORD n = 9;
    PCREDENTIALA *records = NULL;
    CHECK(!pCredGetTargetInfoA("Target", 0, &cached) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(!pCredReadDomainCredentialsA(&info, CRED_CACHE_TARGET_INFORMATION, &n, &records));
    CHECK(GetLastError() == ERROR_NOT_FOUND && n == 0 && !records);
    kind = 1;
    CHECK(pCredGetTargetInfoW(L"target", 0, &wcached));
    CHECK(!wcscmp(wcached->PackageName, L"UnitPkg"));
    CHECK(wcached->CredTypeCount == 1 && wcached->CredTypes[0] == CRED_TYPE_DOMAIN_PASSWORD);
    pCredFree(wcached);
    CHECK(!pCredGetTargetInfoA("target.test", 0, &cached));
    CHECK(pCredGetTargetInfoA("target.test", CRED_ALLOW_NAME_RESOLUTION, &cached));
    CHECK(!strcmp(cached->TargetName, "Target"));
    pCredFree(cached);
    puts("PASS zero_cred");
    return 0;
}
