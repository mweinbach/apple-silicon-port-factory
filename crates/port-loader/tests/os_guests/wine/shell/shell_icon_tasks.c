// Load the noname XP shell ordinal and supply guest-side COM objects for a
// synchronous request, deferred extraction, cancellation and an opaque item.
#undef _WIN32_WINNT
#include "check.h"
#include <shlobj.h>

typedef struct {
    void **vt;
    ULONG refs;
} Obj;
typedef void(CALLBACK *Done)(LPCITEMIDLIST, void *, void *, int, int);
typedef HRESULT(WINAPI *MapAsync)(void *, void *, LPCITEMIDLIST, UINT, Done, void *, void *, int *, int *);
static HRESULT(WINAPI *extract_file)(PCWSTR, int, UINT, HICON *, HICON *, UINT);
static IRunnableTask *queued;
static int called, final, opened, invalid, opaque, extractions;
static const BYTE original[] = {4, 0, 0x81, 0x23, 0, 0};

static ULONG WINAPI addref(Obj *obj) {
    return ++obj->refs;
}
static ULONG WINAPI release(Obj *obj) {
    return --obj->refs;
}
static HRESULT WINAPI location(Obj *obj, UINT flags, WCHAR *file, UINT cap, int *index, UINT *out) {
    if (!obj || !obj->refs || cap < 16 || !file || !index || !out)
        return E_INVALIDARG;
    if (flags & GIL_ASYNC)
        return E_PENDING;
    if (opaque) {
        memcpy(file, L"opaque:item", sizeof(L"opaque:item"));
        *out = GIL_NOTFILENAME;
        *index = 77;
    } else {
        memcpy(file, L"shell32.dll", sizeof(L"shell32.dll"));
        *out = 0;
        *index = (flags & GIL_DEFAULTICON) ? -1 : (flags & GIL_OPENICON) ? -5 : -4;
    }
    return S_OK;
}

static HRESULT WINAPI extract(Obj *obj, PCWSTR name, UINT index, HICON *big, HICON *small, UINT dims) {
    if (!obj || !obj->refs || !opaque || index != 77 || wcscmp(name, L"opaque:item"))
        return E_INVALIDARG;
    ++extractions;
    return extract_file(L"shell32.dll", -3, 0, big, small, dims);
}
static void *icon_vt[] = {0, (void *)addref, (void *)release, (void *)location, (void *)extract};
static Obj icon = {icon_vt, 0};

static HRESULT WINAPI get_ui(Obj *obj, HWND hwnd, UINT count, LPCITEMIDLIST *items, REFIID iid,
                             UINT *reserved, void **out) {
    if (!obj || hwnd || count != 1 || !items || memcmp(*items, original, sizeof(original)) || !iid ||
        iid->Data1 != 0x000214fa || reserved || !out)
        return E_INVALIDARG;
    addref(&icon);
    *out = &icon;
    return S_OK;
}

static HRESULT WINAPI add_task(Obj *obj, IRunnableTask *task, REFGUID id, DWORD_PTR user, DWORD priority) {
    if (!obj || queued || !task || !id || id->Data1 || user != (DWORD_PTR)-1 ||
        priority != ITSAT_DEFAULT_PRIORITY)
        return E_INVALIDARG;
    task->lpVtbl->AddRef(task);
    queued = task;
    return S_OK;
}

static void CALLBACK completed(LPCITEMIDLIST pidl, void *data, void *hint, int index, int selected) {
    ++called;
    if (!pidl || memcmp(pidl, original, sizeof(original)) || data != &called || hint != &icon)
        ++invalid;
    final = index;
    opened = selected;
}

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(shell);
    MapAsync map = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(148));
    CHECK(map && !GetProcAddress(shell, "SHMapIDListToImageListIndexAsync"));
    extract_file = (void *)GetProcAddress(shell, "SHDefExtractIconW");
    CHECK(extract_file);
    int(WINAPI * cached)(LPCWSTR, int, UINT) = (void *)GetProcAddress(shell, "Shell_GetCachedImageIndexW");
    CHECK(cached);
    void *folder_vt[11] = {0};
    folder_vt[10] = (void *)get_ui;
    Obj folder = {folder_vt, 1};
    void *scheduler_vt[4] = {0, 0, 0, (void *)add_task};
    Obj scheduler = {scheduler_vt, 1};
    int normal = -1, selected = -1;
    BYTE bytes[sizeof(original) + 1];
    memcpy(bytes + 1, original, sizeof(original));
    LPCITEMIDLIST id = (LPCITEMIDLIST)(bytes + 1);
    CHECK(map(NULL, &folder, id, GIL_FORSHELL, NULL, NULL, NULL, &normal, &selected) == S_OK);
    CHECK(normal >= 0 && selected >= 0 && normal != selected && !icon.refs);
    CHECK(cached(L"shell32.dll", -4, 0) == normal);
    CHECK(cached(L"shell32.dll", -5, 0) == selected);
    int prev = normal, prev_sel = selected;
    CHECK(map(&scheduler, &folder, id, GIL_ASYNC, NULL, NULL, NULL, &normal, &selected) == E_INVALIDARG);
    CHECK(!queued && !icon.refs && normal == prev && selected == prev_sel);
    CHECK(map(&scheduler, &folder, id, GIL_ASYNC, completed, &called, &icon, &normal, &selected) ==
          E_PENDING);
    CHECK(queued && !called && icon.refs == 1 && normal >= 0 && selected == normal);
    CHECK(normal == cached(L"shell32.dll", -1, 0));
    // The task must own its PIDL until delivery.
    memset(bytes, 0x88, sizeof(bytes));
    CHECK(queued->lpVtbl->IsRunning(queued) == IRTIR_TASK_NOT_RUNNING);
    CHECK(queued->lpVtbl->Suspend(queued) == S_OK);
    CHECK(queued->lpVtbl->Run(queued) == E_PENDING);
    CHECK(queued->lpVtbl->IsRunning(queued) == IRTIR_TASK_SUSPENDED && !called);
    CHECK(queued->lpVtbl->Resume(queued) == S_OK);
    CHECK(queued->lpVtbl->IsRunning(queued) == IRTIR_TASK_FINISHED);
    CHECK(called == 1 && !invalid && final == prev && opened == prev_sel);
    CHECK(queued->lpVtbl->Release(queued) == 0 && !icon.refs);
    queued = NULL;
    memcpy(bytes + 1, original, sizeof(original));
    CHECK(map(&scheduler, &folder, id, GIL_ASYNC, completed, &called, &icon, &normal, NULL) == E_PENDING);
    CHECK(queued && queued->lpVtbl->Kill(queued, TRUE) == S_OK);
    CHECK(queued->lpVtbl->Run(queued) == S_OK && called == 1);
    CHECK(queued->lpVtbl->Release(queued) == 0 && !icon.refs);
    queued = NULL;
    opaque = 1;
    CHECK(map(NULL, &folder, id, 0, NULL, NULL, NULL, &normal, NULL) == S_OK);
    CHECK(normal >= 0 && extractions >= 1 && !icon.refs);
    int count = extractions;
    CHECK(map(NULL, &folder, id, 0, NULL, NULL, NULL, &selected, NULL) == S_OK);
    CHECK(normal == selected && count == extractions && !icon.refs);
    BOOL(WINAPI * init)(BOOL) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(660));
    BOOL(WINAPI * lists)(void **, void **) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(71));
    CHECK(init && lists && !GetProcAddress(shell, "FileIconInit"));
    void *a = NULL, *b = NULL, *c = NULL, *d = NULL;
    CHECK(lists(&a, &b) && a && b);
    CHECK(!init(TRUE) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(init(FALSE));
    CHECK(lists(&c, &d) && a == c && b == d);
    CHECK(cached(L"shell32.dll", -4, 0) >= 0);
    CHECK(FreeLibrary(shell));
    puts("shell_icon_tasks ok");
    puts("PASS shell_icon_tasks");
    return 0;
}
