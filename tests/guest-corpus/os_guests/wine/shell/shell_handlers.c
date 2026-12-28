// Isolated x64 shell-association probe. Uses only CREATE_NEW under guest
// TEMP, fresh virtual registry classes and an in-process test COM callback.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <shlwapi.h>
#include <shlobj.h>

#define EXT L".port-handlers-e78503"
#define REG L"Port.AssocHandler.e78503"
#define PROTO L"port-handler-e78503"
#define CLS L"{98F1D218-603E-4A56-B460-DE3903A0E785}"
#define LOAD(lib, proc)                                             \
    __typeof__(&proc) p##proc = (void *)GetProcAddress(lib, #proc); \
    CHECK(p##proc)
#define OLE(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID cls = {0x98f1d218, 0x603e, 0x4a56, {0xb4, 0x60, 0xde, 0x39, 0x03, 0xa0, 0xe7, 0x85}};
static const GUID execute_id = {0x7f9185b0, 0xcb92, 0x43c5, {0x80, 0xa9, 0x92, 0x27, 0x7a, 0x4f, 0x7b, 0x54}};
static const GUID select_id = {0x1c9cd5bb, 0x98e9, 0x4491, {0xa6, 0x0f, 0x31, 0xaa, 0xcc, 0x72, 0xb8, 0x3c}};
static const GUID query_id = {0xc46ca590, 0x3c3f, 0x11d2, {0xbe, 0xe6, 0x00, 0x00, 0xf8, 0x05, 0xca, 0x57}};
static const GUID enum_id = {0x973810ae, 0x9599, 0x4b88, {0x9e, 0x4d, 0x6e, 0xe9, 0x8c, 0x95, 0x52, 0xda}};
static const GUID folder_id = OLE(0x214e6), data_id = OLE(0x10e);
typedef struct {
    void **table;
} Obj;
static Obj factory, command, selection;
static ULONG factory_refs = 1, refs, created, selected, executed, invalid;
static HRESULT on_select, on_execute;
static WCHAR exe[MAX_PATH], file[MAX_PATH];
static WCHAR cmd[MAX_PATH + 16];
static __typeof__(&CoTaskMemFree) free_name;

static ULONG WINAPI addref(Obj *self) {
    return self == &factory ? ++factory_refs : ++refs;
}
static ULONG WINAPI release(Obj *self) {
    if (self == &factory)
        return --factory_refs;
    if (!refs) {
        ++invalid;
        return 0;
    }
    return --refs;
}
static HRESULT WINAPI query(Obj *self, REFIID id, void **out) {
    if (!id || !out)
        return E_POINTER;
    *out = NULL;
    if (self == &factory) {
        if (id->Data1 <= 1)
            *out = &factory;
    } else if (!id->Data1 || !memcmp(id, &execute_id, sizeof(*id)))
        *out = &command;
    else if (!memcmp(id, &select_id, sizeof(*id)))
        *out = &selection;
    if (!*out)
        return E_NOINTERFACE;
    addref(*out);
    return S_OK;
}
static HRESULT WINAPI create(Obj *self, void *outer, REFIID id, void **out) {
    if (self != &factory || refs || outer || !factory_refs) {
        ++invalid;
        return E_FAIL;
    }
    ++created;
    return query(&command, id, out);
}
static HRESULT WINAPI set_selection(Obj *self, IShellItemArray *array) {
    DWORD count = 0;
    IShellItem *item = NULL;
    LPWSTR text = NULL;
    if (self != &selection || !refs || !array || array->lpVtbl->GetCount(array, &count) != S_OK ||
        count != 1 || array->lpVtbl->GetItemAt(array, 0, &item) != S_OK || !item) {
        ++invalid;
        return E_FAIL;
    }
    HRESULT hr = item->lpVtbl->GetDisplayName(item, SIGDN_FILESYSPATH, &text);
    item->lpVtbl->Release(item);
    int ok = hr == S_OK && text && !lstrcmpiW(text, file);
    if (text)
        free_name(text);
    if (!ok) {
        ++invalid;
        return E_FAIL;
    }
    ++selected;
    return on_select;
}
static HRESULT WINAPI execute(Obj *self) {
    if (self != &command || !refs || selected != created) {
        ++invalid;
        return E_FAIL;
    }
    ++executed;
    return on_execute;
}
static void *factory_table[] = {query, addref, release, create, NULL};
static void *select_table[] = {query, addref, release, set_selection, NULL};
static void *execute_table[] = {query, addref, release, NULL, NULL, NULL, NULL, NULL, NULL, execute};
static Obj factory = {factory_table}, command = {execute_table}, selection = {select_table};

static int text_value(HKEY key, LPCWSTR name, LPCWSTR value) {
    return !RegSetValueExW(key, name, 0, REG_SZ, (const BYTE *)value, (DWORD)(lstrlenW(value) + 1) * 2);
}
static int make_file(LPWSTR path, LPCWSTR leaf) {
    DWORD n = GetTempPathW(MAX_PATH, path);
    if (!n || n + lstrlenW(leaf) >= MAX_PATH)
        return 0;
    memcpy(path + n, leaf, (lstrlenW(leaf) + 1) * 2);
    HANDLE file = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY, NULL);
    if (file == INVALID_HANDLE_VALUE)
        return 0;
    DWORD length = 0;
    int ok = WriteFile(file, "fixture", 7, &length, NULL) && length == 7;
    ok = CloseHandle(file) && ok;
    if (!ok)
        DeleteFileW(path);
    return ok;
}
static int exercise(HMODULE shell) {
    LOAD(shell, SHAssocEnumHandlers);
    LOAD(shell, SHAssocEnumHandlersForProtocolByApplication);
    LOAD(shell, SHBindToParent);
    LOAD(shell, SHCreateDataObject);
    LOAD(shell, ILFree);
    PIDLIST_ABSOLUTE(WINAPI * simple)(LPCWSTR) = (void *)GetProcAddress(shell, "SHSimpleIDListFromPath");
    CHECK(simple);
    PIDLIST_ABSOLUTE pidl = simple(file);
    CHECK(pidl);
    PCUITEMID_CHILD last = NULL;
    IShellFolder *folder = NULL;
    CHECK(pSHBindToParent(pidl, &folder_id, (void **)&folder, &last) == S_OK && folder && last);
    IQueryAssociations *assoc = NULL;
    CHECK(folder->lpVtbl->GetUIObjectOf(folder, NULL, 1, &last, &query_id, NULL, (void **)&assoc) == S_OK &&
          assoc);
    folder->lpVtbl->Release(folder);
    WCHAR buffer[MAX_PATH + 16];
    DWORD len = MAX_PATH + 16;
    CHECK(assoc->lpVtbl->GetString(assoc, 0, ASSOCSTR_COMMAND, NULL, buffer, &len) == S_OK);
    CHECK(!wcscmp(buffer, cmd));
    CHECK(assoc->lpVtbl->Release(assoc) == 0);
    IEnumAssocHandlers *list = NULL;
    CHECK(pSHAssocEnumHandlers(EXT, ASSOC_FILTER_RECOMMENDED, &list) == S_OK && list);
    BYTE packed[18], count[6];
    memset(packed, 0xa8, sizeof(packed));
    memset(count, 0x3b, sizeof(count));
    CHECK(list->lpVtbl->Next(list, 2, (IAssocHandler **)(packed + 1), (ULONG *)(count + 1)) == S_FALSE);
    IAssocHandler *handler = NULL;
    DWORD received = 0;
    memcpy(&handler, packed + 1, sizeof(handler));
    memcpy(&received, count + 1, sizeof(received));
    CHECK(handler && received == 1 && count[0] == 0x3b && count[5] == 0x3b && packed[0] == 0xa8 &&
          packed[9] == 0xa8);
    CHECK(list->lpVtbl->Release(list) == 0);
    LPWSTR text = NULL;
    CHECK(handler->lpVtbl->GetName(handler, &text) == S_OK && text && !lstrcmpiW(text, exe));
    free_name(text);
    CHECK(handler->lpVtbl->GetUIName(handler, &text) == S_OK && text && !wcscmp(text, L"Probe editor"));
    free_name(text);
    int index = -1;
    CHECK(handler->lpVtbl->GetIconLocation(handler, &text, &index) == S_OK && text && !lstrcmpiW(text, exe) &&
          !index);
    free_name(text);
    CHECK(handler->lpVtbl->IsRecommended(handler) == S_OK);
    CHECK(!created && !refs && !invalid);
    PCUITEMID_CHILD children[2] = {(PCUITEMID_CHILD)pidl, (PCUITEMID_CHILD)pidl};
    IDataObject *obj = NULL;
    IAssocHandlerInvoker *invoker = NULL;
    CHECK(pSHCreateDataObject(NULL, 2, children, NULL, &data_id, (void **)&obj) == S_OK && obj);
    CHECK(handler->lpVtbl->CreateInvoker(handler, obj, &invoker) == S_OK && invoker);
    obj->lpVtbl->Release(obj);
    CHECK(invoker->lpVtbl->SupportsSelection(invoker) == S_FALSE);
    CHECK(FAILED(invoker->lpVtbl->Invoke(invoker)) && !created);
    CHECK(invoker->lpVtbl->Release(invoker) == 0);
    CHECK(pSHCreateDataObject(NULL, 1, children, NULL, &data_id, (void **)&obj) == S_OK && obj);
    pILFree(pidl);
    CHECK(handler->lpVtbl->CreateInvoker(handler, obj, &invoker) == S_OK && invoker);
    on_select = E_ABORT;
    CHECK(handler->lpVtbl->Invoke(handler, obj) == E_ABORT);
    CHECK(created == 1 && selected == 1 && !executed && !invalid && !refs);
    obj->lpVtbl->Release(obj);
    CHECK(handler->lpVtbl->Release(handler) == 0);
    CHECK(invoker->lpVtbl->SupportsSelection(invoker) == S_OK);
    on_select = S_OK;
    on_execute = E_ACCESSDENIED;
    CHECK(invoker->lpVtbl->Invoke(invoker) == E_ACCESSDENIED);
    on_execute = S_OK;
    CHECK(invoker->lpVtbl->Invoke(invoker) == S_OK);
    CHECK(created == 3 && selected == 3 && executed == 2 && !invalid && !refs);
    CHECK(invoker->lpVtbl->Release(invoker) == 0);
    CHECK(pSHAssocEnumHandlersForProtocolByApplication(PROTO, &query_id, (void **)&list) == E_NOINTERFACE &&
          !list);
    CHECK(pSHAssocEnumHandlersForProtocolByApplication(PROTO, &enum_id, (void **)&list) == S_OK && list);
    CHECK(list->lpVtbl->Next(list, 1, &handler, NULL) == S_OK && handler);
    CHECK(handler->lpVtbl->GetName(handler, &text) == S_OK && !lstrcmpiW(text, exe));
    free_name(text);
    CHECK(handler->lpVtbl->Release(handler) == 0 && list->lpVtbl->Release(list) == 0);
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(shell && ole);
    LOAD(ole, CoInitializeEx);
    LOAD(ole, CoRegisterClassObject);
    LOAD(ole, CoRevokeClassObject);
    LOAD(ole, CoUninitialize);
    free_name = (void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(free_name);
    CHECK(SUCCEEDED(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED)));
    int have_exe = make_file(exe, L"Port Handler e78503.exe");
    int have_file = have_exe && make_file(file, L"probe" EXT);
    int failed = !have_file;
    if (!failed) {
        cmd[0] = L'"';
        size_t n = wcslen(exe);
        memcpy(cmd + 1, exe, 2 * n);
        memcpy(cmd + n + 1, L"\" \"%1\"", sizeof(L"\" \"%1\""));
    }
    const WCHAR *keys[] = {EXT,
                           REG,
                           PROTO,
                           REG L"\\Application",
                           REG L"\\shell\\open",
                           REG L"\\shell\\open\\command",
                           PROTO L"\\shell\\open\\command"};
    DWORD owned[7] = {0};
    DWORD cookie = 0;
    for (int i = 0; i < 7 && !failed; i++) {
        HKEY key = NULL;
        if (RegCreateKeyExW(HKEY_CLASSES_ROOT, keys[i], 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &key, &owned[i])) {
            failed = 1;
            break;
        }
        if (owned[i] != REG_CREATED_NEW_KEY)
            failed = 1;
        else if (i == 0)
            failed = !text_value(key, L"", REG);
        else if (i == 2)
            failed = !text_value(key, L"URL Protocol", L"");
        else if (i == 3)
            failed = !text_value(key, L"ApplicationName", L"Probe editor");
        else if (i == 4)
            failed = !text_value(key, L"MultiSelectModel", L"Single");
        else if (i >= 5)
            failed = !text_value(key, L"", cmd) || !text_value(key, L"DelegateExecute", CLS);
        if (RegCloseKey(key))
            failed = 1;
    }
    if (!failed && pCoRegisterClassObject(&cls, (IUnknown *)&factory, CLSCTX_INPROC_SERVER,
                                          REGCLS_MULTIPLEUSE, &cookie) != S_OK)
        failed = 1;
    if (!failed)
        failed = exercise(shell);
    if (cookie && pCoRevokeClassObject(cookie) != S_OK)
        failed = 1;
    pCoUninitialize();
    for (int i = 2; i >= 0; --i)
        if (owned[i] == REG_CREATED_NEW_KEY && RegDeleteTreeW(HKEY_CLASSES_ROOT, keys[i]))
            failed = 1;
    if (have_file && !DeleteFileW(file))
        failed = 1;
    if (have_exe && !DeleteFileW(exe))
        failed = 1;
    if (failed)
        fprintf(stderr, "created %lu selected %lu executed %lu invalid %lu refs %lu\n", created, selected,
                executed, invalid, refs);
    CHECK(!failed && !refs && factory_refs == 1);
    puts("PASS shell_handlers");
    return 0;
}
