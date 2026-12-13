// In-memory Windows Installer queries from an AMD64 guest.
// No file, registry, installer or media operations.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msiquery.h>

#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); \
    CHECK(p##name)
#define EQ(a, b) CHECK((a) == (b))
#define CLOSE(h) EQ(pMsiCloseHandle(h), 0u)
#define OPEN(q) EQ(pMsiDatabaseOpenViewW(db, L##q, &view), 0u)
#define EXEC(q) \
    OPEN(q);    \
    EQ(pMsiViewExecute(view, 0), 0u)

int main(void) {
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    BIND(MsiOpenDatabaseA);
    BIND(MsiDatabaseOpenViewW);
    BIND(MsiViewExecute);
    BIND(MsiViewFetch);
    BIND(MsiViewModify);
    BIND(MsiViewGetErrorW);
    BIND(MsiViewGetColumnInfo);
    BIND(MsiViewClose);
    BIND(MsiCloseHandle);
    BIND(MsiCreateRecord);
    BIND(MsiRecordSetInteger);
    BIND(MsiRecordGetInteger);
    BIND(MsiRecordSetStringA);
    BIND(MsiRecordGetStringA);
    BIND(MsiGetLastErrorRecord);

    MSIHANDLE db = 0, view = 0, row = 0, info = 0;
    EQ(pMsiOpenDatabaseA("", MSIDBOPEN_CREATE, &db), 0u);
    EXEC("CREATE TABLE Entry (Section SHORT NOT NULL, Id SHORT NOT NULL, Name CHAR(12), Active SHORT PRIMARY "
         "KEY Section,Id)");
    CLOSE(view);
    EXEC("INSERT INTO Entry VALUES (1,1,'one',NULL)");
    CLOSE(view);
    EXEC("INSERT INTO Entry VALUES (1,2,'two',1)");
    CLOSE(view);
    EXEC("INSERT INTO Entry VALUES (2,1,'three',1)");
    CLOSE(view);
    EXEC("CREATE TABLE Labels (Section SHORT NOT NULL, Kind CHAR(8) NOT NULL PRIMARY KEY Section)");
    CLOSE(view);
    EXEC("INSERT INTO Labels VALUES (1,'red')");
    CLOSE(view);
    EXEC("INSERT INTO Labels VALUES (2,'blue')");
    CLOSE(view);

    EQ(pMsiDatabaseOpenViewW(db, L"DELETE FROM Entry WHERE Id=1 OR", &view), ERROR_BAD_QUERY_SYNTAX);
    EQ(view, 0u);
    EQ(pMsiDatabaseOpenViewW(db, L"SELECT Name FROM Absent", &view), ERROR_BAD_QUERY_SYNTAX);
    row = pMsiGetLastErrorRecord();
    CHECK(row);
    EQ(pMsiRecordGetInteger(row, 1), 2228);
    EQ(pMsiGetLastErrorRecord(), 0u);
    CLOSE(row);

    MSIHANDLE arg = pMsiCreateRecord(1);
    CHECK(arg);
    EQ(pMsiRecordSetInteger(arg, 1, 2), 0u);
    OPEN("UPDATE Entry SET Name=? WHERE Id=?");
    EQ(pMsiViewExecute(view, arg), ERROR_INVALID_PARAMETER);
    CLOSE(view);
    OPEN("SELECT Name, Labels.Kind FROM Entry,Labels WHERE Entry.Section=Labels.Section AND Entry.Id=?");
    EQ(pMsiViewExecute(view, arg), 0u);
    CLOSE(arg);
    EQ(pMsiViewGetColumnInfo(view, MSICOLINFO_TYPES, &info), 0u);
    char out[20];
    DWORD n = sizeof(out);
    EQ(pMsiRecordGetStringA(info, 1, out, &n), 0u);
    CHECK(n == 3 && !strcmp(out, "S12"));
    CLOSE(info);
    EQ(pMsiViewFetch(view, &row), 0u);
    n = sizeof(out);
    EQ(pMsiRecordGetStringA(row, 1, out, &n), 0u);
    CHECK(n == 3 && !strcmp(out, "two"));
    n = sizeof(out);
    EQ(pMsiRecordGetStringA(row, 2, out, &n), 0u);
    CHECK(n == 3 && !strcmp(out, "red"));
    EQ(pMsiRecordSetStringA(row, 1, "updated"), 0u);
    EQ(pMsiViewModify(view, MSIMODIFY_UPDATE, row), 0u);
    EQ(pMsiViewModify(view, MSIMODIFY_DELETE, row), ERROR_FUNCTION_FAILED);
    CLOSE(row);
    EQ(pMsiViewFetch(view, &row), ERROR_NO_MORE_ITEMS);
    EQ(row, 0u);
    EQ(pMsiViewClose(view), 0u);
    CLOSE(view);

    EXEC("SELECT * FROM Entry WHERE Section=1 AND Id=2");
    EQ(pMsiViewFetch(view, &row), 0u);
    n = sizeof(out);
    EQ(pMsiRecordGetStringA(row, 3, out, &n), 0u);
    CHECK(n == 7 && !strcmp(out, "updated"));
    EQ(pMsiRecordGetInteger(row, 4), 1);
    EQ(pMsiViewModify(view, MSIMODIFY_VALIDATE_NEW, row), ERROR_INVALID_DATA);
    unsigned char name[34], size[6];
    memset(name, 0xfa, sizeof(name));
    memset(size, 0xcc, sizeof(size));
    n = 2;
    memcpy(size + 1, &n, 4);
    EQ(pMsiViewGetErrorW(view, (WCHAR *)(name + 1), (DWORD *)(size + 1)), MSIDBERROR_MOREDATA);
    memcpy(&n, size + 1, 4);
    EQ(n, 7u);
    n = 16;
    memcpy(size + 1, &n, 4);
    EQ(pMsiViewGetErrorW(view, (WCHAR *)(name + 1), (DWORD *)(size + 1)), MSIDBERROR_DUPLICATEKEY);
    CHECK(!memcmp(name + 1, L"Section", 16));
    CHECK(name[0] == 0xfa && name[33] == 0xfa && size[0] == 0xcc && size[5] == 0xcc);
    EQ(pMsiViewModify(view, MSIMODIFY_DELETE, row), 0u);
    EQ(pMsiViewModify(view, MSIMODIFY_DELETE, row), ERROR_FUNCTION_FAILED);
    CLOSE(row);
    CLOSE(view);
    CLOSE(db);
    puts("PASS msi_view");
    return 0;
}
