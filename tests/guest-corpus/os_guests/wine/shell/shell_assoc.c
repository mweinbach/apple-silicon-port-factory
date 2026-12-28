#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <shlwapi.h>

static const GUID class_id = {0xa07034fd, 0x6caa, 0x4954, {0xac, 0x3f, 0x97, 0xa2, 0x72, 0x16, 0xf9, 0x8a}};
static const GUID query_id = {0xc46ca590, 0x3c3f, 0x11d2, {0xbe, 0xe6, 0x00, 0x00, 0xf8, 0x05, 0xca, 0x57}};
static const GUID no_id = {0};
static const WCHAR extension[] = L".port-ig-assoc-test";
static const WCHAR progid[] = L"Port.ShellAssoc.Test.1";
static const WCHAR command[] = L"\"C:\\Virtual Editor\\editor.exe\" \"%1\"";
static const WCHAR icon[] = L"iconset.dll,-17";

static int set_text(HKEY key, LPCWSTR name, LPCWSTR value) {
    return RegSetValueExW(key, name, 0, REG_SZ, (const BYTE *)value, (lstrlenW(value) + 1) * sizeof(WCHAR)) ==
           0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE lw = LoadLibraryA("shlwapi.dll");
    CHECK(lw);
#define PROC(name)                                                 \
    __typeof__(&name) p##name = (void *)GetProcAddress(lw, #name); \
    CHECK(p##name)
    PROC(AssocCreate);
    PROC(AssocQueryKeyW);
    PROC(AssocQueryKeyA);
    PROC(AssocQueryStringA);
    PROC(AssocQueryStringW);
    PROC(AssocQueryStringByKeyW);
    PROC(AssocQueryStringByKeyA);
    HKEY source, target, sub, query_key;
    DWORD disp;
    CHECK(!RegCreateKeyExW(HKEY_CLASSES_ROOT, extension, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &source, &disp));
    CHECK(disp == REG_CREATED_NEW_KEY);
    CHECK(!RegCreateKeyExW(HKEY_CLASSES_ROOT, progid, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &target, &disp));
    CHECK(disp == REG_CREATED_NEW_KEY);
    CHECK(set_text(source, NULL, progid));
    CHECK(set_text(source, L"Content Type", L"application/x-assoc-test"));
    CHECK(set_text(target, NULL, L"Association test"));
    DWORD edit_flags = 0x10020003;
    CHECK(!RegSetValueExW(target, L"EditFlags", 0, REG_DWORD, (const BYTE *)&edit_flags, 4));
    CHECK(!RegCreateKeyExW(target, L"shell\\edit\\command", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &sub, &disp));
    CHECK(set_text(sub, NULL, command));
    CHECK(!RegCloseKey(sub));
    CHECK(!RegCreateKeyExW(target, L"DefaultIcon", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &sub, &disp));
    CHECK(set_text(sub, NULL, icon));
    CHECK(!RegCloseKey(sub));
    CHECK(!RegCloseKey(target));
    CHECK(!RegCloseKey(source));
    DWORD len = 0;
    CHECK(pAssocQueryStringW(0, ASSOCSTR_COMMAND, extension, L"edit", NULL, &len) == S_FALSE);
    CHECK(len == sizeof(command) / sizeof(WCHAR));
    BYTE packed[2 + sizeof(command)];
    memset(packed, 0xb7, sizeof(packed));
    CHECK(pAssocQueryStringW(0, ASSOCSTR_COMMAND, extension, L"edit", (LPWSTR)(packed + 1), &len) == S_OK);
    CHECK(!memcmp(packed + 1, command, sizeof(command)));
    CHECK(packed[0] == 0xb7 && packed[1 + sizeof(command)] == 0xb7);
    CHECK(pAssocQueryStringW(0, ASSOCSTR_COMMAND, extension, NULL, NULL, NULL) == E_UNEXPECTED);
    char ansi[100];
    len = sizeof(ansi);
    CHECK(pAssocQueryStringA(0, ASSOCSTR_CONTENTTYPE, ".port-ig-assoc-test", NULL, ansi, &len) == S_OK);
    CHECK(!strcmp(ansi, "application/x-assoc-test"));
    CHECK(pAssocQueryKeyW(0, ASSOCKEY_CLASS, extension, NULL, &query_key) == S_OK);
    WCHAR buffer[MAX_PATH];
    buffer[0] = buffer[1] = 0x67;
    len = 2;
    CHECK(pAssocQueryStringByKeyW(ASSOCF_NOTRUNCATE, ASSOCSTR_DEFAULTICON, query_key, NULL, buffer, &len) ==
          E_POINTER);
    CHECK(!buffer[0] && buffer[1] == 0x67 && len == sizeof(icon) / sizeof(WCHAR));
    len = sizeof(ansi);
    CHECK(pAssocQueryStringByKeyA(0, ASSOCSTR_DEFAULTICON, query_key, NULL, ansi, &len) == S_OK);
    CHECK(!strcmp(ansi, "iconset.dll,-17"));
    IQueryAssociations *obj = NULL;
    /* The first argument is a 16-byte CLSID by value, unlike CoCreateInstance. */
    CHECK(pAssocCreate(no_id, &query_id, (void **)&obj) == CLASS_E_CLASSNOTAVAILABLE);
    CHECK(!obj);
    CHECK(pAssocCreate(class_id, &query_id, (void **)&obj) == S_OK && obj);
    CHECK(obj->lpVtbl->Init(obj, 0, NULL, query_key, NULL) == S_OK);
    CHECK(!RegCloseKey(query_key));
    len = MAX_PATH;
    CHECK(obj->lpVtbl->GetString(obj, 0, ASSOCSTR_DEFAULTICON, NULL, buffer, &len) == S_OK);
    CHECK(!lstrcmpW(buffer, icon));
    DWORD data = 0;
    len = 4;
    CHECK(obj->lpVtbl->GetData(obj, 0, ASSOCDATA_EDITFLAGS, NULL, &data, &len) == S_OK);
    CHECK(len == 4 && data == edit_flags);
    CHECK(obj->lpVtbl->Init(obj, 0, extension, NULL, NULL) == S_OK);
    CHECK(obj->lpVtbl->GetKey(obj, 0, ASSOCKEY_CLASS, NULL, &query_key) == S_OK);
    void *enumerator = (void *)(uintptr_t)0x1111;
    CHECK(obj->lpVtbl->GetEnum(obj, 0, ASSOCENUM_NONE, NULL, &no_id, &enumerator) == E_NOTIMPL);
    CHECK(!enumerator);
    CHECK(obj->lpVtbl->Release(obj) == 0);
    CHECK(!RegCloseKey(query_key));
    CHECK(pAssocQueryKeyA(0, ASSOCKEY_CLASS, ".port-ig-unregistered", NULL, &query_key) ==
          HRESULT_FROM_WIN32(ERROR_NO_ASSOCIATION));
    CHECK(!query_key);
    CHECK(!RegDeleteTreeW(HKEY_CLASSES_ROOT, extension));
    CHECK(!RegDeleteTreeW(HKEY_CLASSES_ROOT, progid));
    puts("PASS shell_assoc");
    return 0;
}
