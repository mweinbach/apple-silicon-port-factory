#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <shellapi.h>
#include <shlobj.h>

_Static_assert(sizeof(CMINVOKECOMMANDINFO) == 56, "Win64 CMINVOKECOMMANDINFO");

static const IID menu_iid = {0x214e4, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const BYTE pidl_bytes[] = {0xcc, 3, 0, 'x', 0, 0};
#define OWNER ((HWND)(uintptr_t)0x123456789000ULL)
#define CHILD ((PCUITEMID_CHILD)(pidl_bytes + 1))
static IShellFolder folder;
static IContextMenu menu;
static HMENU popup;
static ULONG refs = 1;
static UINT expected_flags, expected_offset, invoked, queried;
static int fail_query, omit_default;

static ULONG WINAPI menu_add(IContextMenu *self) {
    (void)self;
    return ++refs;
}
static ULONG WINAPI menu_release(IContextMenu *self) {
    (void)self;
    return --refs;
}
static HRESULT WINAPI get_ui(IShellFolder *self, HWND owner, UINT count, PCUITEMID_CHILD_ARRAY children,
                             REFIID iid, UINT *reserved, void **out) {
    if (self != &folder || owner != OWNER || count != 1 || !children || *children != CHILD || !iid ||
        memcmp(iid, &menu_iid, sizeof(IID)) || reserved || !out)
        return E_INVALIDARG;
    IContextMenu_AddRef(&menu);
    *out = &menu;
    return S_OK;
}
static HRESULT WINAPI query(IContextMenu *self, HMENU handle, UINT index, UINT first, UINT last, UINT flags) {
    if (self != &menu || refs != 2 || !IsMenu(handle) || index || first != 1 || last != 0x7fff ||
        flags != expected_flags)
        return E_INVALIDARG;
    popup = handle;
    queried++;
    if (fail_query)
        return E_NOINTERFACE;
    if (!AppendMenuW(handle, MF_STRING, first, L"One") ||
        !AppendMenuW(handle, MF_STRING, first + 3, L"Four") ||
        (!omit_default && !SetMenuDefaultItem(handle, first, FALSE)))
        return E_UNEXPECTED;
    return 4; /* highest verb offset + 1 */
}
static HRESULT WINAPI invoke(IContextMenu *self, CMINVOKECOMMANDINFO *info) {
    if (self != &menu || !info || !IsMenu(popup) || refs != 2 || info->cbSize != sizeof(*info) ||
        info->hwnd != OWNER || info->fMask != CMIC_MASK_ASYNCOK ||
        (uintptr_t)info->lpVerb != expected_offset || info->lpParameters || info->lpDirectory ||
        info->nShow != SW_SHOWNORMAL || info->dwHotKey || info->hIcon)
        return E_UNEXPECTED;
    invoked++;
    return expected_offset ? E_ACCESSDENIED : S_OK;
}
static IShellFolderVtbl folder_vt = {.GetUIObjectOf = get_ui};
static IContextMenuVtbl menu_vt = {
    .AddRef = menu_add, .Release = menu_release, .QueryContextMenu = query, .InvokeCommand = invoke};

int main(void) {
    HMODULE lib = LoadLibraryW(L"shlwapi.dll");
    CHECK(lib);
#define ORD(num) ((void *)GetProcAddress(lib, MAKEINTRESOURCEA(num)))
    DWORD(WINAPI * perf)(void) = ORD(250);
    HRESULT(WINAPI * run_default)(HWND, IShellFolder *, PCUITEMID_CHILD) = ORD(279);
    void *(WINAPI * cas)(void **, void *, void *) = ORD(342);
    HRESULT(WINAPI * run)(HWND, IShellFolder *, PCUITEMID_CHILD, DWORD) = ORD(363);
    CHECK(perf && run_default && cas && run);
    CHECK(!GetProcAddress(lib, "GetPerfTime") && !GetProcAddress(lib, "SHInvokeDefaultCommand"));
    CHECK(!GetProcAddress(lib, "SHInterlockedCompareExchange") && !GetProcAddress(lib, "SHInvokeCommand"));
    DWORD before = GetTickCount(), sample = perf(), after = GetTickCount();
    CHECK(sample - before <= after - before);

    void *a = (void *)(uintptr_t)0x1234567887654321ULL;
    void *b = (void *)(uintptr_t)0x1111222287654321ULL;
    void *slot = a;
    CHECK(cas(&slot, NULL, b) == a && slot == a);
    CHECK(cas(&slot, b, a) == a && slot == b);
    _Alignas(8) BYTE packed[10];
    memset(packed, 0xcc, sizeof(packed));
    memcpy(packed + 1, &slot, sizeof(slot));
    CHECK(cas((void **)(packed + 1), a, b) == b);
    memcpy(&slot, packed + 1, sizeof(slot));
    CHECK(slot == a && packed[0] == 0xcc && packed[9] == 0xcc);

    folder.lpVtbl = &folder_vt;
    menu.lpVtbl = &menu_vt;
    expected_flags = CMF_DEFAULTONLY;
    CHECK(run_default(OWNER, NULL, CHILD) == E_FAIL);
    CHECK(run_default(OWNER, &folder, CHILD) == S_OK);
    CHECK(refs == 1 && queried == 1 && invoked == 1 && popup && !IsMenu(popup));
    expected_flags = CMF_NORMAL;
    expected_offset = 3;
    CHECK(run(OWNER, &folder, CHILD, 4) == E_ACCESSDENIED);
    CHECK(refs == 1 && queried == 2 && invoked == 2 && !IsMenu(popup));
    fail_query = 1;
    CHECK(run(OWNER, &folder, CHILD, 4) == E_NOINTERFACE);
    CHECK(refs == 1 && queried == 3 && invoked == 2 && !IsMenu(popup));
    fail_query = 0;
    omit_default = 1;
    expected_flags = CMF_DEFAULTONLY;
    CHECK(run_default(OWNER, &folder, CHILD) == E_FAIL);
    CHECK(refs == 1 && queried == 4 && invoked == 2 && !IsMenu(popup));
    puts("PASS shlwapi_commands");
    return 0;
}
