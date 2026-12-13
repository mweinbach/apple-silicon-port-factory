// Exercise the shell view using a message-only parent and virtual drive IDs.
// No visible top-level window and no host filesystem changes are needed.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <shlobj.h>
#include <shlwapi.h>
#include <stddef.h>

_Static_assert(sizeof(SFVM_PROPPAGE_DATA) == 24, "Win64 payload");
_Static_assert(offsetof(SFVM_PROPPAGE_DATA, pfn) == 8, "Win64 callback");
_Static_assert(offsetof(SFVM_PROPPAGE_DATA, lParam) == 16, "Win64 context");

_Static_assert(sizeof(SV2CVW2_PARAMS) == 56, "Win64 view parameters");
_Static_assert(offsetof(SV2CVW2_PARAMS, hwndView) == 48, "Win64 HWND output");

static const GUID view3_iid = {0xec39fa88, 0xf8af, 0x41c5, {0x84, 0x21, 0x38, 0xbe, 0xd2, 0x8f, 0x46, 0x73}};
static const GUID view2_iid = {0x88e39e80, 0x3578, 0x11cf, {0xae, 0x69, 8, 0, 0x2b, 0x2e, 0x12, 0x62}};
static const GUID details_id = {0x137e7700, 0x3573, 0x11cf, {0xae, 0x69, 8, 0, 0x2b, 0x2e, 0x12, 0x62}};
static const GUID list_id = {0x0e1fa5e0, 0x3573, 0x11cf, {0xae, 0x69, 8, 0, 0x2b, 0x2e, 0x12, 0x62}};
static const GUID computer_id = {0x20d04fe0, 0x3aea, 0x1069, {0xa2, 0xd8, 8, 0, 0x2b, 0x30, 0x30, 0x9d}};
static const GUID folder_iid = {0x000214e6, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID view_iid = {0x000214e3, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID fv_iid = {0xcde725b0, 0xccc9, 0x4519, {0x91, 0x7e, 0x32, 0x5d, 0x72, 0xfa, 0xb4, 0xce}};
static const GUID menu_iid = {0x000214e4, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID data_iid = {0x0000010e, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

static HWND parent, notified;
static ULONG refs = 1;
static IShellFolder *computer;
static IStream *state;
static IShellView *focused;
static HRESULT WINAPI activated(IShellBrowser *browser, IShellView *active) {
    (void)browser;
    focused = active;
    return S_OK;
}
static BOOL in_help;
static int pages, reads, writes;
static HRESULT WINAPI query(IShellBrowser *self, REFIID id, void **out) {
    (void)self;
    (void)id;
    *out = NULL;
    return E_NOINTERFACE;
}
static ULONG WINAPI add(IShellBrowser *self) {
    (void)self;
    return ++refs;
}
static ULONG WINAPI drop(IShellBrowser *self) {
    (void)self;
    return --refs;
}
static HRESULT WINAPI get_window(IShellBrowser *self, HWND *out) {
    (void)self;
    *out = parent;
    return S_OK;
}
static HRESULT WINAPI view_state(IShellBrowser *self, DWORD mode, IStream **out) {
    (void)self;
    *out = NULL;
    if (!state)
        return E_NOTIMPL;
    if (mode == STGM_WRITE)
        ++writes;
    else if (mode == STGM_READ)
        ++reads;
    else
        return E_INVALIDARG;
    IStream_AddRef(state);
    *out = state;
    return S_OK;
}
static HRESULT WINAPI help(IShellBrowser *self, BOOL enter) {
    (void)self;
    in_help = enter;
    return S_OK;
}
static BOOL CALLBACK add_page(HPROPSHEETPAGE token, LPARAM param) {
    if (token != (HPROPSHEETPAGE)(UINT_PTR)0xabc || param != (LPARAM)&pages)
        return FALSE;
    ++pages;
    return TRUE;
}
static IShellBrowserVtbl host_vt = {.QueryInterface = query,
                                    .AddRef = add,
                                    .Release = drop,
                                    .GetWindow = get_window,
                                    .ContextSensitiveHelp = help,
                                    .GetViewStateStream = view_state,
                                    .OnViewWindowActive = activated};
static HRESULT CALLBACK created(IShellView *outer, IShellFolder *folder, HWND owner, UINT message, WPARAM wp,
                                LPARAM lp) {
    if (outer || folder != computer || owner != parent)
        return E_INVALIDARG;
    if (message == SFVM_WINDOWCREATED && !lp) {
        notified = (HWND)wp;
        return S_OK;
    }
    if (message == SFVM_ADDPROPERTYPAGES && !wp && lp) {
        const SFVM_PROPPAGE_DATA *data = (void *)lp;
        if (data->dwReserved || data->pfn != add_page)
            return E_INVALIDARG;
        return data->pfn((HPROPSHEETPAGE)(UINT_PTR)0xabc, data->lParam) ? S_OK : E_FAIL;
    }
    return E_NOTIMPL;
}

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE shlw = LoadLibraryW(L"shlwapi.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(shell && user && shlw && ole);
    __typeof__(&CoInitializeEx) initialize = (void *)GetProcAddress(ole, "CoInitializeEx");
    __typeof__(&CoUninitialize) uninitialize = (void *)GetProcAddress(ole, "CoUninitialize");
    __typeof__(&SHOpenFolderAndSelectItems) show =
        (void *)GetProcAddress(shell, "SHOpenFolderAndSelectItems");
    CHECK(initialize && uninitialize && show);
    CHECK(SUCCEEDED(initialize(NULL, COINIT_APARTMENTTHREADED)));
    __typeof__(&SHCreateMemStream) memory_stream = (void *)GetProcAddress(shlw, MAKEINTRESOURCEA(12));
    CHECK(memory_stream);
    __typeof__(&SHCoCreateInstance) activate = (void *)GetProcAddress(shell, "SHCoCreateInstance");
    __typeof__(&SHCreateShellFolderView) create = (void *)GetProcAddress(shell, "SHCreateShellFolderView");
    __typeof__(&SHCreateShellFolderViewEx) create_ex =
        (void *)GetProcAddress(shell, "SHCreateShellFolderViewEx");
    __typeof__(&SHGetIDListFromObject) get_id = (void *)GetProcAddress(shell, "SHGetIDListFromObject");
    __typeof__(&ILFree) free_id = (void *)GetProcAddress(shell, "ILFree");
    __typeof__(&ILIsParent) is_parent = (void *)GetProcAddress(shell, "ILIsParent");
    __typeof__(&CreateWindowExW) create_window = (void *)GetProcAddress(user, "CreateWindowExW");
    __typeof__(&SetFocus) focus = (void *)GetProcAddress(user, "SetFocus");
    __typeof__(&CreatePopupMenu) create_popup = (void *)GetProcAddress(user, "CreatePopupMenu");
    __typeof__(&DestroyMenu) destroy_popup = (void *)GetProcAddress(user, "DestroyMenu");
    __typeof__(&GetMenuItemID) item_id = (void *)GetProcAddress(user, "GetMenuItemID");
    __typeof__(&GetSubMenu) sub_menu = (void *)GetProcAddress(user, "GetSubMenu");
    CHECK(focus && create_popup && destroy_popup && item_id && sub_menu);
    __typeof__(&IsWindow) is_window = (void *)GetProcAddress(user, "IsWindow");
    __typeof__(&DestroyWindow) destroy = (void *)GetProcAddress(user, "DestroyWindow");
    CHECK(activate && create && create_ex && get_id && free_id && is_parent);
    CHECK(create_window && is_window && destroy);
    CHECK((void *)create_ex == (void *)GetProcAddress(shell, MAKEINTRESOURCEA(174)));
    CHECK((void *)create == (void *)GetProcAddress(shell, MAKEINTRESOURCEA(256)));
    CHECK(sizeof(SFV_CREATE) == 32 && sizeof(CSFV) == 56);
    CHECK(activate(NULL, &computer_id, NULL, &folder_iid, (void **)&computer) == S_OK && computer);
    IShellView *view = (void *)1;
    SFV_CREATE modern = {.cbSize = sizeof(modern) - 1, .pshf = computer};
    CHECK(create(&modern, &view) == E_INVALIDARG && !view);
    modern.cbSize++;
    CHECK(create(&modern, &view) == S_OK && view);
    FOLDERSETTINGS settings;
    CHECK(IShellView_GetCurrentInfo(view, &settings) == S_OK && settings.ViewMode == FVM_TILE);
    CHECK(IShellView_Release(view) == 0);
    CHECK(IShellFolder_CreateViewObject(computer, NULL, &view_iid, (void **)&view) == S_OK && view);
    CHECK(IShellView_Release(view) == 0);

    CSFV legacy = {.pshf = computer};
    CHECK(create_ex(&legacy, &view) == S_OK && view);
    CHECK(IShellView_Release(view) == 0);
    legacy.cbSize = sizeof(legacy);
    legacy.pfnCallback = created;
    CHECK(create_ex(&legacy, &view) == S_OK && view);
    IFolderView *fv = NULL;
    CHECK(IShellView_QueryInterface(view, &fv_iid, (void **)&fv) == S_OK && fv);
    CHECK(IFolderView_GetSpacing(fv, NULL) == S_FALSE);
    PIDLIST_ABSOLUTE base = NULL;
    CHECK(get_id((IUnknown *)view, &base) == S_OK && base);
    parent = create_window(0, L"STATIC", L"", 0, 0, 0, 360, 240, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(parent);
    IShellBrowser host = {&host_vt};
    RECT area = {0, 0, 300, 200};
    HWND hwnd = (void *)1;
    settings.ViewMode = FVM_LIST;
    settings.fFlags = 0;
    CHECK(IShellView_CreateViewWindow(view, NULL, &settings, NULL, &area, &hwnd) == E_UNEXPECTED && !hwnd);
    CHECK(IShellView_CreateViewWindow(view, NULL, &settings, &host, &area, &hwnd) == S_OK);
    CHECK(hwnd && is_window(hwnd) && notified == hwnd && refs == 2);
    focus(hwnd);
    CHECK(focused == view);
    CHECK(IShellView_ContextSensitiveHelp(view, TRUE) == S_OK && in_help);
    CHECK(IShellView_ContextSensitiveHelp(view, FALSE) == S_OK && !in_help);
    CHECK(IShellView_AddPropertySheetPages(view, 0, add_page, (LPARAM)&pages) == S_OK && pages == 1);
    CHECK(IShellView_SaveViewState(view) == E_NOTIMPL);
    int count = 0;
    CHECK(IFolderView_ItemCount(fv, SVGIO_ALLVIEW, &count) == S_OK && count > 0);
    PITEMID_CHILD child = NULL;
    CHECK(IFolderView_Item(fv, 0, &child) == S_OK && child);
    PCUITEMID_CHILD request[1] = {child};
    CHECK(show(base, 1, request, OFASI_OPENDESKTOP) == E_NOTIMPL);
    CHECK(IFolderView_ItemCount(fv, SVGIO_SELECTION, &count) == S_OK && count == 0);
    CHECK(show(base, 1, request, 0) == S_OK);
    CHECK(IFolderView_ItemCount(fv, SVGIO_SELECTION, &count) == S_OK && count == 1);
    CHECK(IFolderView_GetSelectionMarkedItem(fv, &count) == S_OK && count == 0);
    CHECK(IShellView_SelectItem(view, child, SVSI_SELECT | SVSI_FOCUSED | SVSI_SELECTIONMARK) == S_OK);
    free_id(child);
    CHECK(IFolderView_ItemCount(fv, SVGIO_SELECTION, &count) == S_OK && count == 1);
    CHECK(IFolderView_GetFocusedItem(fv, &count) == S_OK && count == 0);
    IDataObject *data = NULL;
    CHECK(IShellView_GetItemObject(view, SVGIO_SELECTION, &data_iid, (void **)&data) == S_OK && data);
    PIDLIST_ABSOLUTE id = NULL;
    CHECK(get_id((IUnknown *)data, &id) == S_OK && id && is_parent(base, id, TRUE));
    request[0] = id;
    CHECK(IFolderView_SelectItem(fv, -1, SVSI_DESELECTOTHERS) == S_OK);
    CHECK(show(base, 1, request, 0) == S_OK);
    CHECK(IFolderView_GetFocusedItem(fv, &count) == S_OK && count == 0);
    CHECK(IFolderView_SelectItem(fv, -1, SVSI_DESELECTOTHERS) == S_OK);
    CHECK(show(id, 0, NULL, 0) == S_OK);
    CHECK(IFolderView_ItemCount(fv, SVGIO_SELECTION, &count) == S_OK && count == 1);
    free_id(id);
    free_id(base);
    IDataObject_Release(data);
    IContextMenu *background = NULL;
    CHECK(IShellView_GetItemObject(view, SVGIO_BACKGROUND, &menu_iid, (void **)&background) == S_OK &&
          background);
    HMENU popup = create_popup();
    CHECK(popup && IContextMenu_QueryContextMenu(background, popup, 0, 100, 500, 0) == 257);
    HMENU modes = sub_menu(popup, 0);
    CHECK(modes && item_id(modes, 0) == 143 && item_id(modes, 1) == 144 && item_id(popup, 1) == 356);
    WCHAR text[12] = {0};
    CHECK(IContextMenu_GetCommandString(background, 0x2c, GCS_VERBW, NULL, (char *)text, 12) == S_OK);
    CHECK(!wcscmp(text, L"ViewDetails"));
    CMINVOKECOMMANDINFO info = {.cbSize = sizeof(info), .hwnd = hwnd, .lpVerb = MAKEINTRESOURCEA(0x2c)};
    CHECK(IContextMenu_InvokeCommand(background, &info) == S_OK);
    CHECK(IShellView_GetCurrentInfo(view, &settings) == S_OK && settings.ViewMode == FVM_DETAILS);
    CHECK(IFolderView_ItemCount(fv, SVGIO_SELECTION, &count) == S_OK && count == 1);
    info.lpVerb = "ViewList";
    CHECK(IContextMenu_InvokeCommand(background, &info) == S_OK);
    CHECK(IShellView_GetCurrentInfo(view, &settings) == S_OK && settings.ViewMode == FVM_LIST);
    info.lpVerb = MAKEINTRESOURCEA(0x100);
    CHECK(IContextMenu_InvokeCommand(background, &info) == S_OK);
    CHECK(IFolderView_ItemCount(fv, SVGIO_SELECTION, &count) == S_OK && count == 0);
    CHECK(destroy_popup(popup) && IContextMenu_Release(background) == 0);
    // #73 uses DefView's message IDs, separate from the SFVM callbacks.
    __typeof__(&SHShellFolderView_Message) send_view =
        (void *)GetProcAddress(shell, "SHShellFolderView_Message");
    CHECK(send_view && (void *)send_view == (void *)GetProcAddress(shell, MAKEINTRESOURCEA(73)));
    CHECK(IFolderView_ItemCount(fv, SVGIO_ALLVIEW, &count) == S_OK && count > 0);
    int before = count;
    CHECK(IFolderView_Item(fv, 0, &child) == S_OK && child);
    CHECK(IFolderView_SelectItem(fv, 0, SVSI_SELECT | SVSI_FOCUSED | SVSI_SELECTIONMARK) == S_OK);
    BYTE raw[10];
    memset(raw, 0xbb, sizeof(raw));
    CHECK(send_view(parent, SFVM_GETSELECTEDOBJECTS, (LPARAM)(raw + 1)) == 1);
    PITEMID_CHILD *saved = NULL;
    memcpy(&saved, raw + 1, sizeof(saved));
    CHECK(saved && saved[0] && saved[0] != child && raw[0] == 0xbb && raw[9] == 0xbb);
    CHECK(IShellFolder_CompareIDs(computer, 0, saved[0], child) == S_OK);
    CHECK(send_view(hwnd, SFVM_ADDOBJECT, (LPARAM)child) == -1);
    PITEMID_CHILD update[2] = {NULL, child};
    CHECK(send_view(hwnd, SFVM_UPDATEOBJECT, (LPARAM)update) == -1);
    update[0] = saved[0];
    CHECK(send_view(hwnd, SFVM_UPDATEOBJECT, (LPARAM)update) == 0);
    child = NULL; // SFVM_UPDATEOBJECT takes the second PIDL on success.
    CHECK(IFolderView_GetFocusedItem(fv, &count) == S_OK && count == 0);
    CHECK(send_view(hwnd, SFVM_REMOVEOBJECT, (LPARAM)saved[0]) == 0);
    CHECK(send_view(hwnd, SFVM_REMOVEOBJECT, (LPARAM)saved[0]) == -1);
    CHECK(IFolderView_ItemCount(fv, SVGIO_ALLVIEW, &count) == S_OK && count == before - 1);
    CHECK(IFolderView_ItemCount(fv, SVGIO_SELECTION, &count) == S_OK && count == 0);
    CHECK(send_view(hwnd, SFVM_ADDOBJECT, (LPARAM)saved[0]) == before - 1);
    CHECK(IFolderView_SelectItem(fv, before - 1, SVSI_SELECT | SVSI_FOCUSED) == S_OK);
    send_view(hwnd, SFVM_REARRANGE, 0);
    CHECK(IFolderView_GetFocusedItem(fv, &count) == S_OK && count >= 0 && count < before);
    CHECK(IFolderView_Item(fv, count, &child) == S_OK && child);
    CHECK(IShellFolder_CompareIDs(computer, 0, saved[0], child) == S_OK);
    free_id(child);
    free_id(saved[0]);
    CHECK(!LocalFree(saved));
    CHECK(IShellView_Refresh(view) == S_OK);
    CHECK(IFolderView_ItemCount(fv, SVGIO_SELECTION, &count) == S_OK && count == 0);
    state = memory_stream(NULL, 0);
    CHECK(state);
    CHECK(IFolderView_SetCurrentViewMode(fv, FVM_DETAILS) == S_OK);
    CHECK(IShellView_SaveViewState(view) == S_OK && writes == 1);
    CHECK(IShellView_DestroyViewWindow(view) == S_OK && !is_window(hwnd) && refs == 1);
    settings.ViewMode = FVM_AUTO;
    CHECK(IShellView_CreateViewWindow(view, NULL, &settings, &host, &area, &hwnd) == S_OK);
    CHECK(hwnd && is_window(hwnd) && notified == hwnd && refs == 2 && reads == 1);
    UINT mode = 0;
    CHECK(IFolderView_GetCurrentViewMode(fv, &mode) == S_OK && mode == FVM_DETAILS);
    CHECK(IShellView_DestroyViewWindow(view) == S_OK && !is_window(hwnd) && refs == 1);
    settings.fFlags = FWF_NOBROWSERVIEWSTATE;
    CHECK(IShellView_CreateViewWindow(view, NULL, &settings, &host, &area, &hwnd) == S_OK);
    CHECK(IFolderView_GetCurrentViewMode(fv, &mode) == S_OK && mode == FVM_LIST && reads == 1);
    CHECK(IShellView_SaveViewState(view) == S_FALSE && writes == 1);
    CHECK(IShellView_DestroyViewWindow(view) == S_OK && !is_window(hwnd) && refs == 1);
    IShellView2 *v2 = NULL;
    IShellView3 *v3 = NULL;
    CHECK(IShellView_QueryInterface(view, &view2_iid, (void **)&v2) == S_OK && (void *)v2 == view);
    CHECK(IShellView_QueryInterface(view, &view3_iid, (void **)&v3) == S_OK && (void *)v3 == view);
    settings.ViewMode = FVM_LIST;
    settings.fFlags = FWF_NOCOLUMNHEADER;
    SV2CVW2_PARAMS params = {
        .cbSize = sizeof(params), .pfs = &settings, .psbOwner = &host, .prcView = &area, .pvid = &details_id};
    CHECK(IShellView2_CreateViewWindow2(v2, &params) == S_OK && is_window(params.hwndView));
    SHELLVIEWID current;
    CHECK(IShellView2_GetView(v2, &current, SV2GV_CURRENTVIEW) == S_OK);
    CHECK(!memcmp(&current, &details_id, sizeof(current)));
    CHECK(IFolderView_Item(fv, 0, &child) == S_OK && child);
    CHECK(IShellView2_SelectAndPositionItem(v2, child, SVSI_SELECT, NULL) == S_OK);
    CHECK(IShellView2_HandleRename(v2, child) == S_OK);
    free_id(child);
    CHECK(IShellView2_SaveViewState(v2) == S_OK && writes == 2);
    CHECK(IShellView2_DestroyViewWindow(v2) == S_OK && !is_window(params.hwndView));
    CHECK(IShellView3_CreateViewWindow3(v3, &host, NULL, SV3CVW3_DEFAULT, FWF_SINGLESEL,
                                        FWF_SINGLESEL | FWF_NOVISIBLE, FVM_LIST, NULL, &area, &hwnd) == S_OK);
    CHECK(is_window(hwnd) && IShellView3_GetCurrentInfo(v3, &settings) == S_OK);
    CHECK(settings.ViewMode == FVM_DETAILS && settings.fFlags == (FWF_SINGLESEL | FWF_NOCOLUMNHEADER));
    CHECK(IShellView3_DestroyViewWindow(v3) == S_OK);
    CHECK(IShellView3_CreateViewWindow3(v3, &host, NULL, SV3CVW3_FORCEVIEWMODE | SV3CVW3_FORCEFOLDERFLAGS,
                                        FWF_SINGLESEL, FWF_SINGLESEL | FWF_NOVISIBLE, FVM_DETAILS, &list_id,
                                        &area, &hwnd) == S_OK);
    CHECK(is_window(hwnd) && IShellView3_GetCurrentInfo(v3, &settings) == S_OK);
    CHECK(settings.ViewMode == FVM_LIST && settings.fFlags == FWF_SINGLESEL);
    CHECK(IShellView3_DestroyViewWindow(v3) == S_OK && refs == 1);
    CHECK(IShellView3_Release(v3) == 3);
    CHECK(IShellView2_Release(v2) == 2);
    CHECK(IStream_Release(state) == 0);
    CHECK(IFolderView_Release(fv) == 1);
    CHECK(IShellView_Release(view) == 0);
    CHECK(IShellFolder_Release(computer) == 0);
    CHECK(destroy(parent));
    uninitialize();
    CHECK(FreeLibrary(ole) && FreeLibrary(shlw) && FreeLibrary(user) && FreeLibrary(shell));
    puts("shell_view OK");
    puts("PASS shell_view");
    return 0;
}
