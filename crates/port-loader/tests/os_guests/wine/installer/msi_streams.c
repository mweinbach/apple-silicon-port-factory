// PE guest verifying physical package streams, unaligned reads and read-only catalog views.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msiquery.h>

#define API(name, slot)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); \
    CHECK(p##name != NULL);                                         \
    CHECK((void *)p##name == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(slot)))

static int store(const char *filename, const void *data, DWORD size) {
    DWORD written = 0;
    HANDLE f = CreateFileA(filename, GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(f, data, size, &written, NULL) && written == size);
    CHECK(CloseHandle(f));
    return 0;
}

int main(void) {
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    API(MsiCloseHandle, 8);
    API(MsiCreateRecord, 17);
    API(MsiDatabaseCommit, 20);
    API(MsiDatabaseImportA, 27);
    API(MsiDatabaseOpenViewA, 31);
    API(MsiDatabaseOpenViewW, 32);
    API(MsiOpenDatabaseA, 91);
    API(MsiRecordDataSize, 114);
    API(MsiRecordGetStringA, 117);
    API(MsiRecordReadStream, 120);
    API(MsiRecordSetStringA, 124);
    API(MsiViewExecute, 159);
    API(MsiViewFetch, 160);
    API(MsiViewModify, 163);
    API(MsiDatabaseIsTablePersistentA, 164);
    API(MsiDatabaseIsTablePersistentW, 165);
    API(MsiViewGetColumnInfo, 166);

    char root[MAX_PATH], dir[MAX_PATH], database[MAX_PATH], idt[MAX_PATH], sidecars[MAX_PATH], icon[MAX_PATH];
    DWORD n = GetTempPathA(MAX_PATH, root);
    CHECK(n && n < MAX_PATH - 72);
    snprintf(dir, sizeof(dir), "%spfstreams-%lu-%lu", root, GetCurrentProcessId(), GetTickCount());
    CHECK(CreateDirectoryA(dir, NULL));
    snprintf(database, sizeof(database), "%s\\bundle.msi", dir);
    snprintf(idt, sizeof(idt), "%s\\input.idt", dir);
    snprintf(sidecars, sizeof(sidecars), "%s\\Binary", dir);
    CHECK(CreateDirectoryA(sidecars, NULL));
    snprintf(icon, sizeof(icon), "%s\\Icon.ibd", sidecars);
    const char table[] = "Name\tData\r\ns72\tV0\r\nBinary\tName\r\nIcon\tIcon.ibd\r\n";
    const unsigned char bytes[] = {0x0, 0xff, 'Q', 0x12, 0x00, 0x81, 0x37};
    CHECK(!store(idt, table, sizeof(table) - 1));
    CHECK(!store(icon, bytes, sizeof(bytes)));
    MSIHANDLE db = 0, view = 0, record = 0;
    CHECK(!pMsiOpenDatabaseA(database, MSIDBOPEN_CREATE, &db) && db);
    CHECK(!pMsiDatabaseImportA(db, dir, "input.idt"));
    CHECK(!pMsiDatabaseCommit(db));
    CHECK(!pMsiCloseHandle(db));
    CHECK(DeleteFileA(icon) && RemoveDirectoryA(sidecars) && DeleteFileA(idt));

    // Read twice, including a writable transaction whose storage views must
    // still reject mutation. The archive and payload no longer exist.
    for (int i = 0; i != 2; i++) {
        CHECK(!pMsiOpenDatabaseA(database, i ? MSIDBOPEN_READONLY : MSIDBOPEN_TRANSACT, &db));
        CHECK(pMsiDatabaseIsTablePersistentA(db, "Binary") == MSICONDITION_TRUE);
        CHECK(pMsiDatabaseIsTablePersistentA(db, "_Streams") == MSICONDITION_NONE);
        CHECK(pMsiDatabaseIsTablePersistentW(db, L"_Storages") == MSICONDITION_NONE);
        CHECK(!pMsiDatabaseOpenViewW(db, L"SELECT Name, Data FROM _Streams WHERE Name='Binary.Icon'", &view));
        CHECK(!pMsiViewGetColumnInfo(view, MSICOLINFO_TYPES, &record));
        char name[32];
        n = sizeof(name);
        CHECK(!pMsiRecordGetStringA(record, 1, name, &n) && n == 3 && !strcmp(name, "s62"));
        n = sizeof(name);
        CHECK(!pMsiRecordGetStringA(record, 2, name, &n) && n == 2 && !strcmp(name, "V0"));
        CHECK(!pMsiCloseHandle(record));
        CHECK(!pMsiViewExecute(view, 0) && !pMsiViewFetch(view, &record));
        n = sizeof(name);
        CHECK(!pMsiRecordGetStringA(record, 1, name, &n) && !strcmp(name, "Binary.Icon"));
        CHECK(pMsiRecordDataSize(record, 2) == sizeof(bytes));

        unsigned char count[sizeof(DWORD) + 2], buffer[sizeof(bytes) + 2];
        memset(count, 0xcc, sizeof(count));
        memset(buffer, 0xcc, sizeof(buffer));
        CHECK(!pMsiRecordReadStream(record, 2, NULL, (DWORD *)(count + 1)));
        memcpy(&n, count + 1, sizeof(n));
        CHECK(n == sizeof(bytes) && count[0] == 0xcc && count[sizeof(count) - 1] == 0xcc);
        n = 3;
        memcpy(count + 1, &n, sizeof(n));
        CHECK(!pMsiRecordReadStream(record, 2, (char *)buffer + 1, (DWORD *)(count + 1)));
        memcpy(&n, count + 1, sizeof(n));
        CHECK(n == 3 && !memcmp(buffer + 1, bytes, 3));
        n = sizeof(bytes) - 3;
        CHECK(!pMsiRecordReadStream(record, 2, (char *)buffer + 4, &n) && n == sizeof(bytes) - 3);
        CHECK(!memcmp(buffer + 1, bytes, sizeof(bytes)));
        CHECK(buffer[0] == 0xcc && buffer[sizeof(buffer) - 1] == 0xcc);
        n = 1;
        CHECK(!pMsiRecordReadStream(record, 2, (char *)buffer, &n) && !n && buffer[0] == 0xcc);
        CHECK(!pMsiViewModify(view, MSIMODIFY_REFRESH, record));
        CHECK(!pMsiRecordReadStream(record, 2, NULL, &n) && n == sizeof(bytes));
        CHECK(pMsiViewModify(view, MSIMODIFY_DELETE, record) == ERROR_ACCESS_DENIED);
        CHECK(!pMsiCloseHandle(record));

        record = pMsiCreateRecord(2);
        CHECK(record && !pMsiRecordSetStringA(record, 1, "Binary.Missing"));
        CHECK(pMsiViewModify(view, MSIMODIFY_SEEK, record) == ERROR_FUNCTION_FAILED);
        CHECK(!pMsiRecordSetStringA(record, 1, "Binary.Icon"));
        CHECK(!pMsiViewModify(view, MSIMODIFY_SEEK, record));
        CHECK(pMsiRecordDataSize(record, 2) == sizeof(bytes));
        CHECK(!pMsiCloseHandle(record));
        CHECK(pMsiViewFetch(view, &record) == ERROR_NO_MORE_ITEMS);
        CHECK(!pMsiCloseHandle(view));

        CHECK(!pMsiDatabaseOpenViewA(db, "SELECT Name FROM _Storages", &view));
        CHECK(!pMsiViewExecute(view, 0));
        CHECK(pMsiViewFetch(view, &record) == ERROR_NO_MORE_ITEMS);
        CHECK(!pMsiCloseHandle(view));
        CHECK(!pMsiCloseHandle(db));
    }
    CHECK(DeleteFileA(database) && RemoveDirectoryA(dir));
    CHECK(FreeLibrary(msi));
    puts("PASS msi_streams");
    return 0;
}
