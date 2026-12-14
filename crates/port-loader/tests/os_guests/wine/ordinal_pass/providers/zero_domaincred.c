#undef _WIN32_WINNT
#include "check.h"
#include <wincred.h>
#define LOAD(dll, name) __typeof__(&name) p##name = (void *)GetProcAddress(dll, #name); CHECK(p##name)

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll"), sec = LoadLibraryW(L"sechost.dll");
    CHECK(adv && sec && is_port_builtin(sec));
    LOAD(sec, CredWriteDomainCredentialsA);
    LOAD(sec, CredWriteDomainCredentialsW);
    LOAD(adv, CredReadDomainCredentialsW);
    LOAD(adv, CredReadW);
    LOAD(adv, CredWriteW);
    LOAD(adv, CredGetSessionTypes);
    LOAD(adv, CredDeleteA);
    LOAD(adv, CredFree);
    CREDENTIAL_TARGET_INFORMATIONA a = {0};
    CREDENTIALA record = {0};
    WCHAR payload[] = L"test";
    record.Type = CRED_TYPE_DOMAIN_PASSWORD;
    record.TargetName = "server.example.invalid";
    record.UserName = "TEST\\user";
    record.Persist = CRED_PERSIST_SESSION;
    record.CredentialBlob = (BYTE *)payload;
    record.CredentialBlobSize = sizeof(payload) - 2;
    a.TargetName = record.TargetName;
    CHECK(!pCredWriteDomainCredentialsA(&a, &record, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    a.DnsServerName = "other.invalid";
    CHECK(!pCredWriteDomainCredentialsA(&a, &record, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    a.DnsServerName = record.TargetName;
    CHECK(pCredWriteDomainCredentialsA(&a, &record, 0));
    DWORD types[4] = {0};
    CHECK(pCredGetSessionTypes(4, types) && types[2] == CRED_PERSIST_SESSION);
    CREDENTIAL_TARGET_INFORMATIONW w = {0};
    w.DnsServerName = L"SERVER.example.invalid";
    PCREDENTIALW *rows = NULL, single = NULL;
    DWORD n = 0;
    CHECK(pCredReadDomainCredentialsW(&w, 0, &n, &rows) && n == 1);
    CHECK(!wcscmp(rows[0]->UserName, L"TEST\\user") && !rows[0]->CredentialBlobSize && !rows[0]->CredentialBlob);
    CREDENTIALW updated = *rows[0];
    updated.Comment = L"renamed";
    CHECK(pCredWriteDomainCredentialsW(&w, &updated, CRED_PRESERVE_CREDENTIAL_BLOB));
    updated.Persist = CRED_PERSIST_ENTERPRISE;
    CHECK(!pCredWriteW(&updated, CRED_PRESERVE_CREDENTIAL_BLOB) && GetLastError() == ERROR_NOT_SUPPORTED);
    pCredFree(rows);
    CHECK(pCredReadW(w.DnsServerName, record.Type, 0, &single));
    CHECK(!wcscmp(single->Comment, L"renamed") && !single->CredentialBlobSize && !single->CredentialBlob);
    CHECK(single->Persist == CRED_PERSIST_SESSION);
    pCredFree(single);
    CHECK(pCredDeleteA(record.TargetName, record.Type, 0));
    CHECK(!pCredReadDomainCredentialsW(&w, 0, &n, &rows) && !n && !rows);
    puts("PASS zero_domaincred");
    return 0;
}
