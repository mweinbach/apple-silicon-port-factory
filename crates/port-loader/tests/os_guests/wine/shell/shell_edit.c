// A message-only shell view backed by a guest folder. Its sole PIDL and
// name exist only in this process. SetNameOf never touches a real file.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <shlobj.h>

static const GUID limits_iid = {0x1df0d7f1, 0xb267, 0x4d28, {0x8b, 0x10, 0x12, 0xe2, 0x32, 2, 0xa5, 0xc4}};
static const GUID folder_iid = {0x000214e6, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static __typeof__(&CoTaskMemAlloc) allocate;
static BYTE item[6] = {4, 0, 0x91, 1, 0, 0};
static WCHAR title[25] = L"report.txt";
static IShellFolder folder;
static IItemNameLimits limits;
static HWND parent;
static ULONG refs = 1, enumerators = 0, browser_refs = 1;
static UINT committed = 0, rejected = 0, active = 0, filters = 0;
static BOOL fetched = FALSE;
static PITEMID_CHILD copy_id(void) {
    void *p = allocate(sizeof(item));
    if (p)
        memcpy(p, item, sizeof(item));
    return p;
}
static LPWSTR copy_text(LPCWSTR text) {
    size_t bytes = (wcslen(text) + 1) * sizeof(WCHAR);
    LPWSTR p = allocate(bytes);
    if (p)
        memcpy(p, text, bytes);
    return p;
}
static HRESULT WINAPI query(IShellFolder *self, REFIID iid, void **out) {
    (void)self;
    *out = NULL;
    if (!memcmp(iid, &limits_iid, sizeof(*iid)))
        *out = &limits;
    if (!memcmp(iid, &folder_iid, sizeof(*iid)) || !memcmp(iid, &unknown_iid, sizeof(*iid)))
        *out = &folder;
    if (!*out)
        return E_NOINTERFACE;
    ++refs;
    return S_OK;
}
static ULONG WINAPI retain(IShellFolder *self) {
    (void)self;
    return ++refs;
}
static ULONG WINAPI release(IShellFolder *self) {
    (void)self;
    return --refs;
}
static HRESULT WINAPI limit_query(IItemNameLimits *self, REFIID iid, void **out) {
    (void)self;
    return query(&folder, iid, out);
}
static ULONG WINAPI limit_retain(IItemNameLimits *self) {
    (void)self;
    return ++refs;
}
static ULONG WINAPI limit_release(IItemNameLimits *self) {
    (void)self;
    return --refs;
}
static HRESULT WINAPI valid(IItemNameLimits *self, LPWSTR *allowed, LPWSTR *denied) {
    (void)self;
    *allowed = NULL;
    *denied = copy_text(L"/");
    return *denied ? S_OK : E_OUTOFMEMORY;
}
static HRESULT WINAPI length(IItemNameLimits *self, LPCWSTR name, int *out) {
    (void)self;
    if (!name || wcscmp(name, title))
        return E_INVALIDARG;
    ++filters;
    *out = 24;
    return S_OK;
}
static IItemNameLimitsVtbl limits_vt = {.QueryInterface = limit_query,
                                        .AddRef = limit_retain,
                                        .Release = limit_release,
                                        .GetValidCharacters = valid,
                                        .GetMaxLength = length};
static ULONG WINAPI enum_retain(IEnumIDList *self) {
    (void)self;
    return ++enumerators;
}
static ULONG WINAPI enum_release(IEnumIDList *self) {
    (void)self;
    return --enumerators;
}
static HRESULT WINAPI next(IEnumIDList *self, ULONG count, PITEMID_CHILD *out, ULONG *read) {
    (void)self;
    if (count != 1 || !out || !read)
        return E_INVALIDARG;
    *read = 0;
    *out = NULL;
    if (fetched)
        return S_FALSE;
    *out = copy_id();
    if (!*out)
        return E_OUTOFMEMORY;
    fetched = TRUE;
    *read = 1;
    return S_OK;
}
static IEnumIDListVtbl enum_vt = {.AddRef = enum_retain, .Release = enum_release, .Next = next};
static IEnumIDList cursor = {&enum_vt};
static HRESULT WINAPI enumerate(IShellFolder *self, HWND owner, SHCONTF flags, IEnumIDList **out) {
    (void)self;
    if (!owner || !(flags & SHCONTF_NONFOLDERS) || enumerators)
        return E_UNEXPECTED;
    *out = &cursor;
    fetched = FALSE;
    ++enumerators;
    return S_OK;
}
static HRESULT WINAPI compare(IShellFolder *self, LPARAM column, PCUIDLIST_RELATIVE a, PCUIDLIST_RELATIVE b) {
    (void)self;
    if (column || !a || !b)
        return E_INVALIDARG;
    int order = memcmp(a, b, sizeof(item));
    return order == 0 ? S_OK : (order < 0 ? 0xffff : 1);
}
static HRESULT WINAPI display(IShellFolder *self, PCUITEMID_CHILD id, SHGDNF flags, STRRET *ret) {
    (void)self;
    if (memcmp(id, item, sizeof(item)) || !(flags & SHGDN_INFOLDER))
        return E_INVALIDARG;
    ret->uType = STRRET_WSTR;
    ret->pOleStr = copy_text(title);
    return ret->pOleStr ? S_OK : E_OUTOFMEMORY;
}
static HRESULT WINAPI attrs(IShellFolder *self, UINT count, PCUITEMID_CHILD_ARRAY ids, SFGAOF *flags) {
    (void)self;
    if (count != 1 || !ids || memcmp(ids[0], item, sizeof(item)))
        return E_INVALIDARG;
    *flags &= SFGAO_FILESYSTEM | SFGAO_CANRENAME | SFGAO_CANMOVE | SFGAO_CANCOPY;
    return S_OK;
}
static HRESULT WINAPI rename_item(IShellFolder *self, HWND owner, PCUITEMID_CHILD id, LPCWSTR name,
                                  SHGDNF flags, PITEMID_CHILD *out) {
    (void)self;
    if (owner || flags != SHGDN_INFOLDER || !out || memcmp(id, item, sizeof(item)))
        return E_INVALIDARG;
    *out = NULL;
    if (!wcscmp(name, L"occupied.txt")) {
        ++rejected;
        return E_ACCESSDENIED;
    }
    if (wcscmp(name, L"revised.txt"))
        return E_INVALIDARG;
    *out = copy_id();
    if (!*out)
        return E_OUTOFMEMORY;
    ++item[3];
    ((BYTE *)*out)[3] = item[3];
    memcpy(title, L"revised.txt", sizeof(L"revised.txt"));
    ++committed;
    return S_OK;
}
static IShellFolderVtbl folder_vt = {.QueryInterface = query,
                                     .AddRef = retain,
                                     .Release = release,
                                     .EnumObjects = enumerate,
                                     .CompareIDs = compare,
                                     .GetDisplayNameOf = display,
                                     .SetNameOf = rename_item,
                                     .GetAttributesOf = attrs};
static HRESULT WINAPI host_query(IShellBrowser *self, REFIID iid, void **out) {
    (void)self;
    (void)iid;
    *out = NULL;
    return E_NOINTERFACE;
}
static ULONG WINAPI host_retain(IShellBrowser *self) {
    (void)self;
    return ++browser_refs;
}
static ULONG WINAPI host_release(IShellBrowser *self) {
    (void)self;
    return --browser_refs;
}
static HRESULT WINAPI host_window(IShellBrowser *self, HWND *out) {
    (void)self;
    *out = parent;
    return S_OK;
}
static HRESULT WINAPI host_active(IShellBrowser *self, IShellView *view) {
    (void)self;
    if (!view)
        return E_INVALIDARG;
    ++active;
    return S_OK;
}
static IShellBrowserVtbl host_vt = {.QueryInterface = host_query,
                                    .AddRef = host_retain,
                                    .Release = host_release,
                                    .GetWindow = host_window,
                                    .OnViewWindowActive = host_active};

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll"), user = LoadLibraryW(L"user32.dll"),
            ole = LoadLibraryW(L"ole32.dll");
    CHECK(shell && user && ole);
#define BIND(mod, fn)                                            \
    __typeof__(&fn) fn##_p = (void *)GetProcAddress((mod), #fn); \
    CHECK(fn##_p)
    allocate = (void *)GetProcAddress(ole, "CoTaskMemAlloc");
    CHECK(allocate);
    BIND(shell, SHCreateShellFolderView);
    BIND(shell, CDefFolderMenu_Create2);
    BIND(user, CreateWindowExW);
    BIND(user, DestroyWindow);
    BIND(user, IsWindow);
    BIND(user, GetWindowTextW);
    BIND(user, SetWindowTextW);
    BIND(user, GetFocus);
    BIND(user, SetFocus);
    BIND(user, SendMessageW);
    BIND(user, CreatePopupMenu);
    BIND(user, DestroyMenu);
    parent = CreateWindowExW_p(0, L"STATIC", L"", 0, 0, 0, 360, 220, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(parent);
    folder.lpVtbl = &folder_vt;
    limits.lpVtbl = &limits_vt;
    IShellBrowser host = {&host_vt};
    SFV_CREATE desc = {.cbSize = sizeof(desc), .pshf = &folder};
    IShellView *view = NULL;
    CHECK(SHCreateShellFolderView_p(&desc, &view) == S_OK && view && refs == 2);
    RECT rect = {0, 0, 300, 180};
    FOLDERSETTINGS settings = {FVM_LIST, FWF_NOBROWSERVIEWSTATE};
    HWND hwnd = NULL;
    CHECK(IShellView_CreateViewWindow(view, NULL, &settings, &host, &rect, &hwnd) == S_OK && hwnd);
    SetFocus_p(hwnd);
    CHECK(active && browser_refs == 2 && !enumerators);
    PCUITEMID_CHILD id = (void *)item;
    CHECK(IShellView_SelectItem(view, id, SVSI_EDIT) == S_OK);
    HWND edit = GetFocus_p();
    WCHAR buf[40];
    CHECK(edit && edit != hwnd && GetWindowTextW_p(edit, buf, 40) == 10 && !wcscmp(buf, title));
    CHECK(SendMessageW_p(edit, EM_GETLIMITTEXT, 0, 0) == 24 && filters == 1);
    CHECK(SendMessageW_p(edit, EM_GETSEL, 0, 0) == (6L << 16));
    SendMessageW_p(edit, WM_CHAR, '/', 0);
    CHECK(GetWindowTextW_p(edit, buf, 40) == 10 && !wcscmp(buf, title));
    CHECK(SetWindowTextW_p(edit, L"cancel.txt"));
    SendMessageW_p(edit, WM_KEYDOWN, VK_ESCAPE, 0);
    CHECK(!IsWindow_p(edit) && !committed && !rejected);

    // The selected guest child may be renamed via its shell menu as well.
    USHORT empty = 0;
    IContextMenu *menu = NULL;
    CHECK(CDefFolderMenu_Create2_p((void *)&empty, hwnd, 1, &id, &folder, NULL, 0, NULL, &menu) == S_OK &&
          menu);
    HMENU popup = CreatePopupMenu_p();
    CHECK(popup && IContextMenu_QueryContextMenu(menu, popup, 0, 1, 200, CMF_CANRENAME) == 81);
    CMINVOKECOMMANDINFO info = {.cbSize = sizeof(info), .hwnd = hwnd, .lpVerb = MAKEINTRESOURCEA(0x50)};
    CHECK(IContextMenu_InvokeCommand(menu, &info) == S_OK);
    edit = GetFocus_p();
    CHECK(edit && edit != hwnd && SetWindowTextW_p(edit, L"aborted.txt"));
    SetFocus_p(parent);
    CHECK(!IsWindow_p(edit) && !committed && !rejected);
    info.lpVerb = "rename";
    CHECK(IContextMenu_InvokeCommand(menu, &info) == S_OK);
    edit = GetFocus_p();
    CHECK(edit && edit != hwnd && SetWindowTextW_p(edit, L"discard.txt"));
    CHECK(IShellView_Refresh(view) == S_OK && !IsWindow_p(edit) && !committed);
    CHECK(FAILED(IContextMenu_InvokeCommand(menu, &info)));
    CHECK(IContextMenu_Release(menu) == 0 && DestroyMenu_p(popup));

    CHECK(IShellView_SelectItem(view, id, SVSI_SELECT | SVSI_FOCUSED) == S_OK);
    SendMessageW_p(hwnd, WM_KEYDOWN, VK_F2, 0);
    edit = GetFocus_p();
    CHECK(edit && edit != hwnd && SetWindowTextW_p(edit, L"occupied.txt"));
    SendMessageW_p(edit, WM_KEYDOWN, VK_RETURN, 0);
    CHECK(!IsWindow_p(edit) && !committed && rejected == 1 && !wcscmp(title, L"report.txt"));
    SendMessageW_p(hwnd, WM_KEYDOWN, VK_F2, 0);
    edit = GetFocus_p();
    CHECK(edit && edit != hwnd && SetWindowTextW_p(edit, L"revised.txt"));
    SendMessageW_p(edit, WM_KEYDOWN, VK_RETURN, 0);
    CHECK(!IsWindow_p(edit) && committed == 1 && rejected == 1 && !wcscmp(title, L"revised.txt"));
    CHECK(filters == 5 && refs == 2 && !enumerators);
    SendMessageW_p(hwnd, WM_KEYDOWN, VK_F2, 0);
    edit = GetFocus_p();
    CHECK(edit && edit != hwnd && GetWindowTextW_p(edit, buf, 40) == 11 && !wcscmp(buf, title));
    CHECK(IShellView_DestroyViewWindow(view) == S_OK && !IsWindow_p(edit));
    CHECK(IShellView_Release(view) == 0 && refs == 1 && browser_refs == 1);
    CHECK(DestroyWindow_p(parent));
    CHECK(FreeLibrary(ole) && FreeLibrary(user) && FreeLibrary(shell));
    puts("shell_edit OK");
    puts("PASS shell_edit");
    return 0;
}
