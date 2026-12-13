// Shell clipboard, PIDL and guest IShellFolder callback conformance. This test
// uses synthetic PIDLs and creates no user files or visible windows.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <shlobj.h>

#define LOAD(fn)                                                \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(shell, #fn); \
    CHECK(p##fn)
#define SLOT(fn, n) CHECK((void *)p##fn == (void *)GetProcAddress(shell, MAKEINTRESOURCEA(n)))
static const GUID folder_iid = {0x000214e6, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID data_iid = {0x0000010e, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

struct FolderProxy {
    IShellFolder base;
    IShellFolder *target;
    PCUITEMID_CHILD expected;
    int binds, ui_calls;
};

static HRESULT WINAPI on_bind(IShellFolder *self, PCUIDLIST_RELATIVE pidl, IBindCtx *ctx, REFIID iid,
                              void **out) {
    struct FolderProxy *proxy = (struct FolderProxy *)self;
    ++proxy->binds;
    if (!pidl || ctx || !iid || memcmp(iid, &folder_iid, sizeof(*iid)) || !out)
        return E_INVALIDARG;
    return IShellFolder_BindToObject(proxy->target, pidl, ctx, iid, out);
}

static HRESULT WINAPI on_ui(IShellFolder *self, HWND hwnd, UINT count, PCUITEMID_CHILD_ARRAY items,
                            REFIID iid, UINT *reserved, void **out) {
    struct FolderProxy *proxy = (struct FolderProxy *)self;
    ++proxy->ui_calls;
    if (hwnd || count != 1 || !items || items[0] != proxy->expected || !iid ||
        memcmp(iid, &data_iid, sizeof(*iid)) || reserved || !out)
        return E_INVALIDARG;
    return IShellFolder_GetUIObjectOf(proxy->target, hwnd, count, items, iid, reserved, out);
}
static IShellFolderVtbl proxy_vt = {.BindToObject = on_bind, .GetUIObjectOf = on_ui};

static int check_drag(HMODULE shell, IDataObject *data) {
    LOAD(SHDoDragDrop);
    SLOT(SHDoDragDrop, 88);
    HRESULT(WINAPI * reg)(HWND, IDropTarget *) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(86));
    HRESULT(WINAPI * revoke)(HWND) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(87));
    CHECK(reg && revoke);
    CHECK(!GetProcAddress(shell, "SHRegisterDragDrop") && !GetProcAddress(shell, "SHRevokeDragDrop"));
    CHECK(!GetProcAddress(shell, "#86") && !GetProcAddress(shell, "#87"));
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(user);
    __typeof__(&PostMessageW) post = (void *)GetProcAddress(user, "PostMessageW");
    CHECK(post);
    // Ordinal 86 lazily initializes OLE on this thread. Queue Escape before
    // entering the local drag loop. No keyboard or mouse events leave the guest.
    CHECK(reg(NULL, NULL) == DRAGDROP_E_INVALIDHWND);
    CHECK(revoke(NULL) == DRAGDROP_E_INVALIDHWND);
    BYTE guarded[6];
    memset(guarded, 0x5a, sizeof(guarded));
    CHECK(post(NULL, WM_KEYDOWN, VK_ESCAPE, 0));
    CHECK(pSHDoDragDrop(NULL, data, NULL, DROPEFFECT_COPY, (DWORD *)(guarded + 1)) == DRAGDROP_S_CANCEL);
    DWORD effect;
    memcpy(&effect, guarded + 1, sizeof(effect));
    CHECK(effect == DROPEFFECT_NONE && guarded[0] == 0x5a && guarded[5] == 0x5a);
    CHECK(FreeLibrary(user));
    return 0;
}

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(shell);
    LOAD(SHGetDesktopFolder);
    LOAD(SHGetIDListFromObject);
    LOAD(SHGetDataFromIDListA);
    LOAD(SHGetDataFromIDListW);
    LOAD(SHBindToFolderIDListParent);
    LOAD(SHBindToObject);
    LOAD(SHBindToParent);
    LOAD(SHGetRealIDL);
    LOAD(CIDLData_CreateFromIDArray);
    LOAD(SHCoCreateInstance);
    LOAD(ILFindLastID);
    LOAD(ILFree);
    LOAD(ILIsEqual);
    SLOT(CIDLData_CreateFromIDArray, 83);
    SLOT(SHGetRealIDL, 98);
    SLOT(SHCoCreateInstance, 102);
    PIDLIST_ABSOLUTE(WINAPI * simple)(LPCWSTR) = (void *)GetProcAddress(shell, "SHSimpleIDListFromPath");
    CHECK(simple);
    IShellFolder *desktop = NULL, *other = NULL, *parent = NULL;
    CHECK(pSHGetDesktopFolder(NULL) == E_INVALIDARG);
    CHECK(pSHGetDesktopFolder(&desktop) == S_OK && desktop);
    CHECK(pSHCoCreateInstance(L"{00021400-0000-0000-C000-000000000046}", NULL, NULL, &folder_iid,
                              (void **)&other) == S_OK &&
          other == desktop);
    IShellFolder_Release(other);
    PCUITEMID_CHILD last = (void *)1;
    CHECK(pSHBindToParent(NULL, &folder_iid, (void **)&parent, &last) == E_INVALIDARG && !last);
    PIDLIST_ABSOLUTE list = simple(L"C:\\shell-probe\\selection.txt");
    CHECK(list);
    struct FolderProxy proxy = {.base = {&proxy_vt}, .target = desktop};
    CHECK(pSHBindToFolderIDListParent(&proxy.base, list, &folder_iid, (void **)&parent, &last) == S_OK);
    CHECK(parent && proxy.binds == 1 && last == pILFindLastID(list));
    PIDLIST_ABSOLUTE parent_id = NULL;
    CHECK(pSHGetIDListFromObject((IUnknown *)parent, &parent_id) == S_OK && parent_id);
    CHECK(pSHBindToObject(NULL, parent_id, NULL, &folder_iid, (void **)&other) == S_OK && other);
    IShellFolder_Release(other);
    BYTE guarded[sizeof(WIN32_FIND_DATAW) + 2];
    memset(guarded, 0xe3, sizeof(guarded));
    CHECK(pSHGetDataFromIDListW(parent, last, 1, guarded + 1, sizeof(WIN32_FIND_DATAW) - 1) == E_INVALIDARG);
    CHECK(guarded[1] == 0xe3);
    CHECK(pSHGetDataFromIDListW(parent, last, 1, guarded + 1, sizeof(WIN32_FIND_DATAW)) == S_OK);
    WIN32_FIND_DATAW info;
    memcpy(&info, guarded + 1, sizeof(info));
    CHECK(!wcscmp(info.cFileName, L"selection.txt"));
    CHECK(guarded[0] == 0xe3 && guarded[sizeof(guarded) - 1] == 0xe3);
    WIN32_FIND_DATAA ansi;
    CHECK(pSHGetDataFromIDListA(parent, last, 1, &ansi, sizeof(ansi)) == S_OK);
    CHECK(!strcmp(ansi.cFileName, "selection.txt"));
    proxy.target = parent;
    proxy.expected = last;
    PITEMID_CHILD real = NULL;
    CHECK(pSHGetRealIDL(&proxy.base, last, &real) == S_OK);
    CHECK(real && proxy.ui_calls == 1 && real != list && pILIsEqual(real, list));
    pILFree(real);
    IDataObject *data = NULL;
    CHECK(pCIDLData_CreateFromIDArray(parent_id, 1, &last, &data) == S_OK && data);
    PIDLIST_ABSOLUTE copied = NULL;
    CHECK(pSHGetIDListFromObject((IUnknown *)data, &copied) == S_OK && pILIsEqual(copied, list));
    pILFree(copied);
    CHECK(check_drag(shell, data) == 0);
    IDataObject_Release(data);
    pILFree(parent_id);
    pILFree(list);
    IShellFolder_Release(parent);
    IShellFolder_Release(desktop);
    CHECK(FreeLibrary(shell));
    puts("shell_com OK");
    puts("PASS shell_com");
    return 0;
}
