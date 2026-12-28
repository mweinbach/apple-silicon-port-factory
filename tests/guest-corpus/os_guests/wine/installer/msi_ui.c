// Probe silent Installer error actions and callback dispatch. No native
// dialog, executable custom action, external product or real data is used.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msiquery.h>

#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); \
    CHECK(p##name)
#define EQ(a, b) CHECK((a) == (b))
static __typeof__(&MsiRecordGetInteger) read_int;
static __typeof__(&MsiRecordGetFieldCount) fields;
static __typeof__(&MsiSetExternalUIA) set_text;
static __typeof__(&MsiRecordGetStringA) read_text;
struct counters {
    unsigned records, ansi, wide, failure, consume;
    MSIHANDLE last;
};
static struct counters calls;

static int WINAPI on_ansi(LPVOID ctx, UINT type, LPCSTR message) {
    ++calls.ansi;
    if (ctx != &calls || type != INSTALLMESSAGE_ERROR || !message || strcmp(message, "Abort message"))
        ++calls.failure;
    return IDOK;
}
static int WINAPI on_wide(LPVOID ctx, UINT type, LPCWSTR message) {
    ++calls.wide;
    if (ctx != &calls || type != INSTALLMESSAGE_ERROR || !message || wcscmp(message, L"Abort message"))
        ++calls.failure;
    return IDOK;
}
static int WINAPI on_record(LPVOID ctx, UINT type, MSIHANDLE record) {
    ++calls.records;
    calls.last = record;
    char text[32] = {0};
    DWORD len = sizeof(text);
    if (ctx != &calls || type != INSTALLMESSAGE_ERROR || !record || read_int(record, 1) != 25001 ||
        read_text(record, 0, text, &len) || strcmp(text, "Abort message"))
        ++calls.failure;
    if (calls.consume == 2) {
        if (set_text(on_ansi, INSTALLLOGMODE_ERROR, &calls))
            ++calls.failure;
    }
    return calls.consume == 1 ? IDOK : 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    BIND(MsiOpenDatabaseA);
    BIND(MsiDatabaseOpenViewA);
    BIND(MsiViewExecute);
    BIND(MsiCloseHandle);
    BIND(MsiOpenPackageA);
    BIND(MsiDoActionA);
    BIND(MsiSetExternalUIA);
    BIND(MsiSetExternalUIW);
    BIND(MsiSetInternalUI);
    BIND(MsiSetExternalUIRecord);
    BIND(MsiRecordGetFieldCount);
    BIND(MsiRecordGetInteger);
    BIND(MsiRecordGetStringA);
    fields = pMsiRecordGetFieldCount;
    read_int = pMsiRecordGetInteger;
    read_text = pMsiRecordGetStringA;
    set_text = pMsiSetExternalUIA;
    INSTALLUILEVEL saved = pMsiSetInternalUI(INSTALLUILEVEL_NONE, NULL);
    CHECK(saved != INSTALLUILEVEL_NOCHANGE);
    EQ(pMsiSetInternalUI(INSTALLUILEVEL_NOCHANGE, NULL), INSTALLUILEVEL_NONE);
    MSIHANDLE db = 0, session = 0;
    EQ(pMsiOpenDatabaseA("", MSIDBOPEN_CREATE, &db), 0u);
    const char *sql[] = {"CREATE TABLE CustomAction (Action CHAR(72) NOT NULL, Type SHORT NOT NULL, Source "
                         "CHAR(72), Target CHAR(255) PRIMARY KEY Action)",
                         "CREATE TABLE Error (Error SHORT NOT NULL, Message CHAR(72) PRIMARY KEY Error)",
                         "INSERT INTO CustomAction VALUES ('Stop',19,NULL,'25001')",
                         "INSERT INTO Error VALUES (25001,'Abort message')"};
    for (unsigned i = 0; i < sizeof(sql) / sizeof(sql[0]); i++) {
        MSIHANDLE view;
        EQ(pMsiDatabaseOpenViewA(db, sql[i], &view), 0u);
        EQ(pMsiViewExecute(view, 0), 0u);
        EQ(pMsiCloseHandle(view), 0u);
    }
    char ref[32];
    snprintf(ref, sizeof(ref), "#%lu", db);
    EQ(pMsiOpenPackageA(ref, &session), 0u);
    INSTALLUI_HANDLER_RECORD old = on_record;
    EQ(pMsiSetExternalUIRecord(on_record, INSTALLLOGMODE_ERROR, &calls, &old), 0u);
    CHECK(!old);
    CHECK(!pMsiSetExternalUIW(on_wide, INSTALLLOGMODE_ERROR, &calls));
    EQ(pMsiDoActionA(session, "Stop"), ERROR_INSTALL_FAILURE);
    CHECK(calls.records == 1 && calls.wide == 1 && calls.ansi == 0 && calls.failure == 0);
    CHECK(fields(calls.last) == 0xffffffffu);
    calls.consume = 1;
    EQ(pMsiDoActionA(session, "Stop"), ERROR_INSTALL_FAILURE);
    CHECK(calls.records == 2 && calls.wide == 1 && calls.ansi == 0 && calls.failure == 0);
    calls.consume = 2;
    EQ(pMsiDoActionA(session, "Stop"), ERROR_INSTALL_FAILURE);
    CHECK(calls.records == 3 && calls.wide == 1 && calls.ansi == 1 && calls.failure == 0);
    EQ(pMsiSetExternalUIRecord(NULL, 0, NULL, &old), 0u);
    CHECK(old == on_record);
    CHECK(pMsiSetExternalUIA(on_ansi, INSTALLLOGMODE_WARNING, &calls) == on_ansi);
    EQ(pMsiDoActionA(session, "Stop"), ERROR_INSTALL_FAILURE);
    CHECK(calls.records == 3 && calls.ansi == 1);
    CHECK(pMsiSetExternalUIA(NULL, 0, NULL) == on_ansi);
    EQ(pMsiCloseHandle(session), 0u);
    EQ(pMsiCloseHandle(db), 0u);
    EQ(pMsiSetInternalUI(saved, NULL), INSTALLUILEVEL_NONE);
    puts("PASS msi_ui");
    return 0;
}
