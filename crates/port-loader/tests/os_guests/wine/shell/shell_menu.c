// Synthetic PIDL, private HMENU and guest-only DFM callback. Never invoke
// the clipboard verbs or load registry handlers in this probe.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#include <stddef.h>

_Static_assert(sizeof(DEFCONTEXTMENU) == 72, "Win64 DEFCONTEXTMENU");
_Static_assert(offsetof(DEFCONTEXTMENU, apidl) == 40, "selection pointer");
_Static_assert(offsetof(DEFCONTEXTMENU, aKeys) == 64, "extension keys");
_Static_assert(sizeof(QCMINFO) == 32, "Win64 QCMINFO");
_Static_assert(sizeof(DFMICS) == 40, "Win64 DFMICS");
_Static_assert(sizeof(CMINVOKECOMMANDINFO) == 56, "Win64 CMINVOKECOMMANDINFO");
_Static_assert(sizeof(CMINVOKECOMMANDINFOEX) == 104, "Win64 CMINVOKECOMMANDINFOEX");
_Static_assert(offsetof(CMINVOKECOMMANDINFOEX, lpVerbW) == 64, "Unicode verb");

static const GUID folder_iid = {0x000214e6, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID menu3_iid = {0xbcfce0a0, 0xec17, 0x11d0, {0x8d, 0x10, 0, 0xa0, 0xc9, 0x0f, 0x27, 0x19}};
static IShellFolder *folder;
static PIDLIST_ABSOLUTE original;
static HMENU popup;
static int merges, calls, messages, retains = 1;
static __typeof__(&InsertMenuW) insert;
static __typeof__(&SHGetIDListFromObject) get_id;
static __typeof__(&ILFree) free_id;
static __typeof__(&ILIsEqual) equal_id;

static HRESULT CALLBACK route(IShellFolder *f, HWND owner, IDataObject *data, UINT message, WPARAM wp,
                              LPARAM lp) {
    if (f != folder || owner || !data)
        return E_INVALIDARG;
    switch (message) {
    case DFM_MERGECONTEXTMENU: {
        QCMINFO *q = (QCMINFO *)lp;
        if (wp || !q || q->hmenu != popup || q->indexMenu != 0 || q->idCmdFirst != 100 ||
            q->idCmdLast != 102 || q->pIdMap)
            return E_INVALIDARG;
        PIDLIST_ABSOLUTE id = NULL;
        if (get_id((IUnknown *)data, &id) != S_OK || !id)
            return E_FAIL;
        BOOL same = equal_id(id, original);
        free_id(id);
        if (!same || !insert(popup, q->indexMenu, MF_BYPOSITION, q->idCmdFirst, L"Guest action"))
            return E_FAIL;
        q->idCmdFirst++;
        ++merges;
        return S_OK;
    }
    case DFM_GETVERBW:
        if (LOWORD(wp) || HIWORD(wp) < 6 || !lp)
            return E_INVALIDARG;
        memcpy((void *)lp, L"guest", 6 * sizeof(WCHAR));
        return S_OK;
    case DFM_VALIDATECMD:
        return wp == 0 ? S_OK : S_FALSE;
    case DFM_MAPCOMMANDNAME:
        if (wp && lp && !wcscmp((LPCWSTR)wp, L"guest")) {
            *(int *)lp = 0;
            return S_OK;
        }
        return E_NOTIMPL;
    case DFM_INVOKECOMMANDEX: {
        DFMICS *i = (DFMICS *)lp;
        if (wp || !i || i->cbSize != sizeof(*i) || i->idCmdFirst != 100 || !i->pici)
            return E_INVALIDARG;
        return E_NOTIMPL;
    }
    case DFM_INVOKECOMMAND:
        if (wp || !lp || wcscmp((LPCWSTR)lp, L"payload"))
            return E_INVALIDARG;
        ++calls;
        return S_OK;
    case DFM_WM_INITMENUPOPUP:
        if ((HMENU)wp != popup || lp)
            return E_INVALIDARG;
        ++messages;
        return S_OK;
    default:
        return E_NOTIMPL;
    }
}

static ULONG WINAPI retain(IContextMenuCB *self) {
    (void)self;
    return ++retains;
}
static ULONG WINAPI release(IContextMenuCB *self) {
    (void)self;
    return --retains;
}
static HRESULT WINAPI object_route(IContextMenuCB *self, IShellFolder *f, HWND owner, IDataObject *data,
                                   UINT message, WPARAM wp, LPARAM lp) {
    if (!self || retains != 2)
        return E_UNEXPECTED;
    return route(f, owner, data, message, wp, lp);
}
static IContextMenuCBVtbl callback_vt = {.AddRef = retain, .Release = release, .CallBack = object_route};

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(shell && user);
    __typeof__(&CDefFolderMenu_Create2) legacy = (void *)GetProcAddress(shell, "CDefFolderMenu_Create2");
    __typeof__(&SHCreateDefaultContextMenu) modern =
        (void *)GetProcAddress(shell, "SHCreateDefaultContextMenu");
    __typeof__(&SHBindToParent) bind = (void *)GetProcAddress(shell, "SHBindToParent");
    __typeof__(&CreatePopupMenu) create_menu = (void *)GetProcAddress(user, "CreatePopupMenu");
    __typeof__(&GetMenuItemID) item_id = (void *)GetProcAddress(user, "GetMenuItemID");
    __typeof__(&GetMenuItemCount) count = (void *)GetProcAddress(user, "GetMenuItemCount");
    __typeof__(&DestroyMenu) destroy = (void *)GetProcAddress(user, "DestroyMenu");
    PIDLIST_ABSOLUTE(WINAPI * simple)(LPCWSTR) = (void *)GetProcAddress(shell, "SHSimpleIDListFromPath");
    insert = (void *)GetProcAddress(user, "InsertMenuW");
    get_id = (void *)GetProcAddress(shell, "SHGetIDListFromObject");
    free_id = (void *)GetProcAddress(shell, "ILFree");
    equal_id = (void *)GetProcAddress(shell, "ILIsEqual");
    CHECK(legacy && modern && bind && create_menu && item_id && count && destroy);
    CHECK(simple && insert && get_id && free_id && equal_id);
    CHECK((void *)legacy == (void *)GetProcAddress(shell, MAKEINTRESOURCEA(701)));

    PCUITEMID_CHILD child = NULL;
    original = simple(L"C:\\MenuTests\\Synthetic.txt");
    CHECK(original && bind(original, &folder_iid, (void **)&folder, &child) == S_OK && child);
    IContextMenu *menu = (void *)1;
    CHECK(legacy(NULL, NULL, 1, &child, folder, route, 1, NULL, &menu) == E_INVALIDARG && !menu);
    CHECK(legacy(NULL, NULL, 1, &child, folder, route, 0, NULL, &menu) == S_OK && menu);
    CHECK(IContextMenu_Release(menu) == 0);

    IContextMenuCB callback = {&callback_vt};
    DEFCONTEXTMENU setup = {.psf = folder, .pcmcb = &callback, .cidl = 1, .apidl = &child};
    for (int round = 0; round < 2; ++round) {
        IContextMenu3 *context = NULL;
        if (!round) {
            CHECK(legacy(NULL, NULL, 1, &child, folder, route, 0, NULL, &menu) == S_OK && menu);
            CHECK(IContextMenu_QueryInterface(menu, &menu3_iid, (void **)&context) == S_OK);
            CHECK(IContextMenu_Release(menu) == 1);
        } else {
            BYTE odd[sizeof(setup) + 1];
            memcpy(odd + 1, &setup, sizeof(setup));
            CHECK(modern((DEFCONTEXTMENU *)(odd + 1), &menu3_iid, (void **)&context) == S_OK);
            CHECK(retains == 2);
        }
        CHECK(context);
        popup = create_menu();
        CHECK(popup);
        CHECK(IContextMenu3_QueryContextMenu(context, popup, 0, 100, 102, 0) == 3);
        CHECK(count(popup) == 3 && item_id(popup, 0) == 100 && item_id(popup, 2) == 102);
        CHECK(merges == round + 1);
        WCHAR verb[16];
        CHECK(IContextMenu3_GetCommandString(context, 0, GCS_VERBW, NULL, (LPSTR)verb, 16) == S_OK);
        CHECK(!wcscmp(verb, L"guest"));
        CHECK(IContextMenu3_GetCommandString(context, 0, GCS_VALIDATEW, NULL, NULL, 0) == S_OK);
        CHECK(IContextMenu3_GetCommandString(context, 3, GCS_VALIDATEW, NULL, NULL, 0) == S_FALSE);
        char copy[5];
        CHECK(IContextMenu3_GetCommandString(context, 2, GCS_VERBA, NULL, copy, 5) == S_OK);
        CHECK(!memcmp(copy, "copy", 5));
        LRESULT result = -1;
        CHECK(IContextMenu3_HandleMenuMsg2(context, WM_INITMENUPOPUP, (WPARAM)popup, 0, &result) == S_OK);
        CHECK(!result && messages == round + 1);
        CMINVOKECOMMANDINFO info = {
            .cbSize = sizeof(info), .lpVerb = MAKEINTRESOURCEA(0), .lpParameters = "payload"};
        CHECK(IContextMenu3_InvokeCommand(context, &info) == S_OK);
        CMINVOKECOMMANDINFOEX ex = {
            .cbSize = sizeof(ex), .fMask = CMIC_MASK_UNICODE, .lpVerbW = verb, .lpParametersW = L"payload"};
        CHECK(IContextMenu3_InvokeCommand(context, (CMINVOKECOMMANDINFO *)&ex) == S_OK);
        CHECK(calls == 2 * (round + 1));
        CHECK(destroy(popup));
        CHECK(IContextMenu3_Release(context) == 0 && retains == 1);
    }
    IContextMenu3 *child_menu = NULL;
    CHECK(IShellFolder_GetUIObjectOf(folder, NULL, 1, &child, &menu3_iid, NULL, (void **)&child_menu) ==
              S_OK &&
          child_menu);
    CHECK(IContextMenu3_Release(child_menu) == 0);
    CHECK(IShellFolder_Release(folder) == 0);
    free_id(original);
    CHECK(FreeLibrary(user) && FreeLibrary(shell));
    puts("shell_menu OK");
    puts("PASS shell_menu");
    return 0;
}
