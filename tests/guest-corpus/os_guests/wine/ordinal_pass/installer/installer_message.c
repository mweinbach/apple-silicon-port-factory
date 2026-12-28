// Installer message filters and reentrant handling of a borrowed record.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msiquery.h>
#define BIND(name) __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); CHECK(p##name)

typedef LANGID (WINAPI *load_str_w)(MSIHANDLE, UINT, WCHAR *, int, LANGID);
typedef LANGID (WINAPI *load_str_a)(MSIHANDLE, UINT, char *, int, LANGID);
static __typeof__(&MsiRecordGetInteger) read_integer;
static __typeof__(&MsiSetExternalUIA) change_text;
static MSIHANDLE borrowed;
static int text_count, record_count;
static int WINAPI text(void *context, UINT kind, LPCSTR value) {
    if (context != &text_count || kind != INSTALLMESSAGE_USER || strcmp(value, "answer 42")) return -7;
    text_count++;
    return 7;
}
static int WINAPI record(void *context, UINT kind, MSIHANDLE value) {
    if (context != &record_count || kind != INSTALLMESSAGE_USER || read_integer(value, 1) != 42) return -5;
    borrowed = value;
    if (++record_count == 1) return 6;
    change_text(text, INSTALLLOGMODE_USER, &text_count);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    BIND(MsiOpenDatabaseA);
    BIND(MsiOpenPackageA);
    BIND(MsiCreateRecord);
    BIND(MsiRecordSetStringA);
    BIND(MsiRecordSetInteger);
    BIND(MsiRecordGetInteger);
    BIND(MsiProcessMessage);
    BIND(MsiSetInternalUI);
    BIND(MsiSetExternalUIRecord);
    BIND(MsiSetExternalUIA);
    BIND(MsiCloseHandle);
    read_integer = pMsiRecordGetInteger;
    change_text = pMsiSetExternalUIA;
    CHECK((void *)pMsiProcessMessage == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(103)));
    load_str_w loadw = (load_str_w)(void *)GetProcAddress(msi, MAKEINTRESOURCEA(197));
    load_str_a loada = (load_str_a)(void *)GetProcAddress(msi, "MsiLoadStringA");
    CHECK(loadw && loada);
    CHECK((void *)loadw == (void *)GetProcAddress(msi, "MsiLoadStringW"));
    CHECK((void *)loada == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(196)));
    WCHAR wide[32] = {0x2323};
    char ansi[32] = {0};
    CHECK(loadw(~0u, 5, wide, 1, 0) == 0 && wide[0] == 0x2323);
    CHECK(loadw(~0u, 5, wide, 32, 0x409) == 0x409 && !wcscmp(wide, L"path %s not found"));
    CHECK(loada(~0u, 9, ansi, 15, 0) == 0x409 && !strcmp(ansi, "insert disk %s"));

    CHECK(pMsiProcessMessage(0, INSTALLMESSAGE_INITIALIZE, 0) == -1);
    CHECK(pMsiProcessMessage(0, INSTALLMESSAGE_INFO, 0) == ERROR_INVALID_HANDLE);
    MSIHANDLE database = 0, install = 0, row = pMsiCreateRecord(1);
    INSTALLUILEVEL original = pMsiSetInternalUI(INSTALLUILEVEL_NONE, NULL);
    CHECK(row && pMsiOpenDatabaseA("", MSIDBOPEN_CREATE, &database) == 0);
    char name[32];
    snprintf(name, sizeof(name), "#%lu", (unsigned long)database);
    CHECK(pMsiOpenPackageA(name, &install) == 0);
    CHECK(pMsiRecordSetStringA(row, 0, "answer [1]") == 0);
    CHECK(pMsiRecordSetInteger(row, 1, 42) == 0);
    CHECK(pMsiSetExternalUIRecord(record, INSTALLLOGMODE_USER, &record_count, NULL) == 0);
    CHECK(pMsiProcessMessage(install, INSTALLMESSAGE_COMMONDATA, row) == -1);
    CHECK(pMsiProcessMessage(install, INSTALLMESSAGE_USER, row) == 6);
    CHECK(record_count == 1 && text_count == 0 && borrowed && borrowed != row);
    CHECK(pMsiCloseHandle(borrowed) == ERROR_INVALID_HANDLE);
    CHECK(pMsiProcessMessage(install, INSTALLMESSAGE_USER, row) == 7);
    CHECK(record_count == 2 && text_count == 1);
    CHECK(pMsiSetExternalUIRecord(NULL, 0, NULL, NULL) == 0);
    CHECK(pMsiSetExternalUIA(NULL, 0, NULL) == text);
    CHECK(pMsiCloseHandle(row) == 0 && pMsiCloseHandle(install) == 0 && pMsiCloseHandle(database) == 0);
    pMsiSetInternalUI(original, NULL);
    puts("PASS installer_message");
    return 0;
}
