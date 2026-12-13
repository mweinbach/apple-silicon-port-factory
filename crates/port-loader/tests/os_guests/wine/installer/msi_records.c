// MSI session and record calls from an AMD64 guest. The input is a private
// synthetic database, the sequence contains only type 51 property actions.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msiquery.h>

#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); \
    CHECK(p##name)
#define API(name, slot) \
    BIND(name);         \
    CHECK((void *)p##name == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(slot)))
#define EQ(a, b) CHECK((a) == (b))

int main(void) {
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    BIND(MsiOpenDatabaseA);
    BIND(MsiDatabaseOpenViewA);
    BIND(MsiViewExecute);
    BIND(MsiCloseHandle);
    BIND(MsiOpenPackageA);
    BIND(MsiDatabaseCommit);
    BIND(MsiEvaluateConditionW);
    BIND(MsiCreateRecord);
    BIND(MsiRecordSetStringA);
    BIND(MsiRecordGetInteger);
    BIND(MsiRecordReadStream);
    BIND(MsiGetSummaryInformationA);
    BIND(MsiSummaryInfoPersist);
    BIND(MsiSummaryInfoGetPropertyA);
    API(MsiSequenceA, 132);
    API(MsiSequenceW, 133);
    API(MsiFormatRecordA, 170);
    API(MsiFormatRecordW, 171);
    API(MsiSummaryInfoSetPropertyA, 152);
    API(MsiRecordSetStreamA, 122);
    API(MsiRecordSetStreamW, 123);
    API(MsiProvideComponentA, 104);
    API(MsiProvideComponentW, 107);

    char root[MAX_PATH], dir[MAX_PATH], source[MAX_PATH];
    DWORD n = GetTempPathA(sizeof(root), root);
    CHECK(n && n < MAX_PATH - 72);
    snprintf(dir, sizeof(dir), "%sprecs-%lu-%lu", root, GetCurrentProcessId(), GetTickCount());
    CHECK(CreateDirectoryA(dir, NULL));
    snprintf(source, sizeof(source), "%s\\sample.msi", dir);
    MSIHANDLE db = 0, session = 0, info = 0, rec = 0;
    EQ(pMsiOpenDatabaseA(source, MSIDBOPEN_CREATE, &db), 0u);
    CHECK(db);
    const char *sql[] = {"CREATE TABLE CustomAction (Action CHAR(72) NOT NULL, Type SHORT NOT NULL, Source "
                         "CHAR(72), Target CHAR(255) PRIMARY KEY Action)",
                         "CREATE TABLE Plan (Action CHAR(72) NOT NULL, Condition CHAR(255), Sequence SHORT "
                         "PRIMARY KEY Action)",
                         "INSERT INTO CustomAction VALUES ('Initial', 51, 'STEP', 'ready')",
                         "INSERT INTO CustomAction VALUES ('Final', 51, 'RESULT', '[STEP]-ok')",
                         "INSERT INTO Plan VALUES ('Final', 'STEP = \"ready\"', 20)",
                         "INSERT INTO Plan VALUES ('Initial', NULL, 10)",
                         "INSERT INTO Plan VALUES ('Skipped', '0', 1)"};
    for (unsigned i = 0; i < sizeof(sql) / sizeof(sql[0]); ++i) {
        MSIHANDLE view = 0;
        EQ(pMsiDatabaseOpenViewA(db, sql[i], &view), 0u);
        EQ(pMsiViewExecute(view, 0), 0u);
        EQ(pMsiCloseHandle(view), 0u);
    }
    EQ(pMsiGetSummaryInformationA(db, NULL, 1, &info), 0u);
    EQ(pMsiSummaryInfoSetPropertyA(info, 2, 30, 0, NULL, "Held"), 0u);
    EQ(pMsiSummaryInfoSetPropertyA(info, 14, 3, 500, NULL, NULL), ERROR_FUNCTION_FAILED);
    EQ(pMsiSummaryInfoPersist(info), 0u);
    EQ(pMsiCloseHandle(info), 0u);
    EQ(pMsiDatabaseCommit(db), 0u);
    EQ(pMsiCloseHandle(db), 0u);

    rec = pMsiCreateRecord(2);
    CHECK(rec);
    EQ(pMsiRecordSetStringA(rec, 1, "+1"), 0u);
    CHECK((UINT)pMsiRecordGetInteger(rec, 1) == 0x80000000u);
    EQ(pMsiRecordSetStringA(rec, 1, "4294967297"), 0u);
    EQ(pMsiRecordGetInteger(rec, 1), 1);
    EQ(pMsiRecordSetStreamW(rec, 1, NULL), ERROR_INVALID_FIELD);
    EQ(pMsiRecordSetStreamA(rec, 2, source), 0u);
    char out[64];
    const unsigned char magic[] = {0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1};
    n = 8;
    EQ(pMsiRecordReadStream(rec, 2, out, &n), 0u);
    CHECK(n == 8 && memcmp(out, magic, 8) == 0);
    DWORD remaining = 0;
    EQ(pMsiRecordReadStream(rec, 2, NULL, &remaining), 0u);
    EQ(pMsiRecordSetStreamW(rec, 2, NULL), 0u);
    EQ(pMsiRecordReadStream(rec, 2, NULL, &n), 0u);
    CHECK(n == remaining + 8 && n >= 2048);
    EQ(pMsiGetSummaryInformationA(0, source, 0, &info), 0u);
    UINT ty = 0;
    n = sizeof(out);
    EQ(pMsiSummaryInfoGetPropertyA(info, 2, &ty, NULL, NULL, out, &n), 0u);
    CHECK(ty == 30 && n == 4 && !strcmp(out, "Held"));
    EQ(pMsiCloseHandle(info), 0u);

    EQ(pMsiOpenPackageA(source, &session), 0u);
    EQ(pMsiSequenceW(session, L"Plan", 0), 0u);
    EQ(pMsiSequenceA(session, NULL, 0), ERROR_INVALID_PARAMETER);
    EQ(pMsiEvaluateConditionW(session, L"RESULT = \"ready-ok\""), MSICONDITION_TRUE);
    EQ(pMsiRecordSetStringA(rec, 0, "{[X_missing]}{[RESULT]}:[1]"), 0u);
    EQ(pMsiRecordSetStringA(rec, 1, "[STEP]"), 0u);
    n = sizeof(out);
    EQ(pMsiFormatRecordA(session, rec, out, &n), 0u);
    CHECK(!strcmp(out, "ready-ok:ready") && n == 14);
    unsigned char odd[64], count[6];
    memset(odd, 0xad, sizeof(odd));
    memset(count, 0xcd, sizeof(count));
    n = 31;
    memcpy(count + 1, &n, sizeof(n));
    EQ(pMsiFormatRecordW(session, rec, (LPWSTR)(odd + 1), (DWORD *)(count + 1)), 0u);
    memcpy(&n, count + 1, sizeof(n));
    CHECK(n == 14 && !memcmp(odd + 1, L"ready-ok:ready", 30));
    CHECK(odd[0] == 0xad && odd[31] == 0xad && count[0] == 0xcd && count[5] == 0xcd);
    EQ(pMsiProvideComponentA(NULL, NULL, NULL, 0, NULL, NULL), ERROR_INVALID_PARAMETER);
    EQ(pMsiProvideComponentW(NULL, NULL, NULL, 0, NULL, NULL), ERROR_INVALID_PARAMETER);
    EQ(pMsiCloseHandle(rec), 0u);
    EQ(pMsiCloseHandle(session), 0u);
    CHECK(DeleteFileA(source));
    CHECK(RemoveDirectoryA(dir));
    puts("PASS msi_records");
    return 0;
}
