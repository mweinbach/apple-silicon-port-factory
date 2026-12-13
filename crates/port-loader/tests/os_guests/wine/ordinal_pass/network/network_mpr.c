#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    DWORD size, phase, status;
    void *context;
} legacy_notify;
typedef struct {
    DWORD size;
    HWND owner;
    NETRESOURCEA resource;
    DWORD flags;
    LPSTR access;
    LPDWORD capacity;
    DWORD result, context;
} notify_add;
typedef DWORD (WINAPI *observer)(legacy_notify *, void *);
typedef DWORD (WINAPI *register_fn)(DWORD, observer);
typedef void *(WINAPI *context_fn)(observer);
typedef DWORD (WINAPI *add_fn)(LPCWSTR, LPCWSTR, LPCWSTR);
typedef DWORD (WINAPI *cancel_fn)(LPCSTR, BOOL);
typedef DWORD (WINAPI *get_fn)(LPCWSTR, DWORD, DWORD *);
typedef DWORD (WINAPI *set_fn)(LPCSTR, DWORD, DWORD);
typedef DWORD (WINAPI *session_fn)(LPCWSTR, HWND);
typedef DWORD (WINAPI *dialog_fn)(void *);
typedef DWORD (WINAPI *change_fn)(LPCWSTR, HWND, DWORD, void *);
typedef DWORD (WINAPI *error_fn)(DWORD, LPSTR);
typedef void (WINAPI *custom_fn)(LPSTR);
typedef DWORD (WINAPI *last_fn)(DWORD *, LPSTR, DWORD, LPSTR, DWORD);

static int events;
static context_fn current;
static DWORD WINAPI added(legacy_notify *info, void *payload) {
    notify_add *add = (notify_add *)payload;
    if (info->size != sizeof(*info) || add->size != sizeof(*add) ||
        !add->resource.lpLocalName || strcmp(add->resource.lpLocalName, "V:") ||
        !add->resource.lpRemoteName || strcmp(add->resource.lpRemoteName, "\\\\guest\\local"))
        return ERROR_INVALID_DATA;
    if (info->phase == 0 && !current(added)) {
        info->context = &events;
        if (current(added) == &events) events |= 1;
    } else if (info->phase == 1 && current(added) == &events && info->status == NO_ERROR &&
               add->access && !strcmp(add->access, "V:") && add->capacity && *add->capacity == 3) {
        events |= 2;
    }
    return NO_ERROR;
}

#define GET(type, var, symbol) type var = (type)(void *)GetProcAddress(mpr, #symbol); CHECK(var)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(mpr);
    GET(register_fn, observe, NPSNotifyRegisterA);
    GET(context_fn, context, NPSNotifyGetContextA);
    GET(add_fn, add, WNetAddConnectionW);
    GET(cancel_fn, cancel, WNetCancelConnectionA);
    GET(set_fn, set_status, PwdSetPasswordStatusA);
    GET(get_fn, get_status, PwdGetPasswordStatusW);
    GET(session_fn, logon, WNetLogonW);
    GET(session_fn, logoff, WNetLogoffW);
    GET(dialog_fn, dialog, NPSAuthenticationDialogA);
    GET(change_fn, change, PwdChangePasswordW);
    GET(error_fn, extended, NPSSetExtendedErrorA);
    GET(custom_fn, custom, NPSSetCustomTextA);
    GET(last_fn, last, WNetGetLastErrorA);
    current = context;
    CHECK(observe(3, added) == ERROR_INVALID_PARAMETER);
    CHECK(observe(0, NULL) == ERROR_INVALID_ADDRESS);
    CHECK(observe(0, added) == NO_ERROR && !current(added));
    CHECK(add(L"\\\\guest\\local", NULL, L"V:") == NO_ERROR);
    CHECK(events == 3 && !current(added));
    CHECK(change(NULL, NULL, 0, NULL) == ERROR_NOT_SUPPORTED);
    CHECK(cancel("V:", FALSE) == NO_ERROR);
    CHECK(change(NULL, NULL, 0, NULL) == ERROR_NO_NETWORK);

    DWORD status = 0xdeadbeef;
    CHECK(set_status("guest-status", 5, 0x5678) == NO_ERROR);
    CHECK(get_status(L"GUEST-STATUS", 5, &status) == NO_ERROR && status == 0x5678);
    CHECK(get_status(L"GUEST-STATUS", 4, &status) == NO_ERROR && status == 0);
    CHECK(set_status("guest-status", 5, 0) == NO_ERROR);
    CHECK(logon(NULL, NULL) == ERROR_NO_NETWORK && GetLastError() == ERROR_NO_NETWORK);
    CHECK(logoff(NULL, NULL) == ERROR_NO_NETWORK);
    DWORD short_dialog = 4;
    CHECK(dialog(&short_dialog) == ERROR_INVALID_ADDRESS && short_dialog == 4);
    DWORD empty_dialog[26] = {104};
    CHECK(dialog(empty_dialog) == MAXDWORD && empty_dialog[0] == 104);
    CHECK(extended(707, "old") == NO_ERROR);
    custom("message");
    char text[16], provider[64];
    CHECK(last(&status, text, sizeof(text), provider, sizeof(provider)) == NO_ERROR);
    CHECK(status == 707 && !strcmp(text, "message") && !strcmp(provider, "Microsoft Windows Network"));
    puts("PASS network_mpr");
    return 0;
}
