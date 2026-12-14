#include "check.h"

typedef struct { USHORT length, max; char *data; } counted;
typedef struct { WCHAR *key, *value; } param;
#define BIND(ret, sym, ...) ret (WINAPI *p##sym)(__VA_ARGS__) = (void *)GetProcAddress(net, #sym); CHECK(p##sym)

int main(void) {
    HMODULE net = LoadLibraryA("netapi32.dll");
    CHECK(net && is_port_builtin(net));
    BIND(DWORD, NetApiBufferFree, void *);
    BIND(char *, NetpAllocStrFromStr, const char *);
    BIND(DWORD, NetpAllocTStrFromString, const counted *, WCHAR **);
    BIND(DWORD, NetpOpenConfigData, HANDLE *, LPCWSTR, LPCWSTR, BOOL);
    BIND(DWORD, NetpCloseConfigData, HANDLE);
    BIND(DWORD, NetpGetConfigValue, HANDLE, LPCWSTR, WCHAR **);
    BIND(DWORD, NetpGetConfigDword, HANDLE, LPCWSTR, DWORD, DWORD *);
    BIND(DWORD, NetpGetConfigBool, HANDLE, LPCWSTR, BOOL, BOOL *);
    BIND(DWORD, NetpGetConfigTStrArray, HANDLE, LPCWSTR, WCHAR **);
    BIND(DWORD, NetpSetConfigDword, HANDLE, LPCWSTR, DWORD);
    BIND(DWORD, NetpSetConfigBool, HANDLE, LPCWSTR, BOOL);
    BIND(DWORD, NetpSetConfigTStrArray, HANDLE, LPCWSTR, LPCWSTR);
    BIND(DWORD, NetConfigSet, LPCWSTR, LPCWSTR, LPCWSTR, DWORD, DWORD, param *, DWORD);
    BIND(DWORD, NetConfigGet, LPCWSTR, LPCWSTR, LPCWSTR, WCHAR **);

    char src[] = "abc\xfe";
    char *copy = pNetpAllocStrFromStr(src);
    CHECK(copy && copy != src && !memcmp(copy, src, sizeof(src)));
    CHECK(!pNetApiBufferFree(copy));
    counted text = {3,4,src};
    BYTE raw[sizeof(text)+1];
    memcpy(raw+1,&text,sizeof(text));
    WCHAR *out = NULL;
    CHECK(!pNetpAllocTStrFromString((counted *)(raw+1), &out));
    CHECK(out && !wcscmp(out, L"abc") && !pNetApiBufferFree(out));
    text.length = 5;
    CHECK(pNetpAllocTStrFromString(&text, &out) == ERROR_INVALID_PARAMETER && !out);

    LPCWSTR name = L"TypedTest";
    HANDLE h = NULL, ro = NULL;
    CHECK(pNetpOpenConfigData(&h, NULL, name, FALSE) == 2146 && !h);
    param entry = {L"Enabled", L"yes"};
    CHECK(!pNetConfigSet(NULL, NULL, name, 0, 0, &entry, 0));
    CHECK(!pNetpOpenConfigData(&h, NULL, name, FALSE) && h);
    CHECK(!pNetpOpenConfigData(&ro, NULL, name, TRUE) && ro);
    BOOL b = FALSE;
    CHECK(!pNetpGetConfigBool(ro, entry.key, FALSE, &b) && b);
    CHECK(!pNetpGetConfigValue(h, entry.key, &out) && !wcscmp(out, L"yes"));
    CHECK(!pNetApiBufferFree(out));
    CHECK(pNetpSetConfigBool(ro, entry.key, FALSE) == ERROR_ACCESS_DENIED);
    CHECK(!pNetpSetConfigBool(h, entry.key, FALSE));
    CHECK(!pNetpGetConfigBool(ro, entry.key, TRUE, &b) && !b);
    DWORD n = 0;
    CHECK(!pNetpGetConfigDword(ro, L"Size", 50, &n) && n == 50);
    CHECK(!pNetpSetConfigDword(h, L"Size", 12345));
    BYTE unaligned[6] = {1,0,0,0,0,2};
    CHECK(!pNetpGetConfigDword(ro, L"Size", 0, (DWORD *)(unaligned+1)));
    memcpy(&n,unaligned+1,4);
    CHECK(n == 12345 && unaligned[0] == 1 && unaligned[5] == 2);
    CHECK(!pNetConfigGet(NULL, name, L"Size", &out) && !wcscmp(out, L"12345"));
    CHECK(!pNetApiBufferFree(out));
    WCHAR list[] = L"first\0second\0";
    CHECK(!pNetpSetConfigTStrArray(h, L"Order", list));
    CHECK(!pNetpCloseConfigData(h));
    CHECK(pNetpCloseConfigData(h) == ERROR_INVALID_HANDLE);
    CHECK(!pNetpGetConfigTStrArray(ro, L"Order", &out) && !memcmp(out, list, sizeof(list)));
    CHECK(!pNetApiBufferFree(out));
    CHECK(!pNetpCloseConfigData(ro));
    puts("PASS zero_netparams");
    return 0;
}
