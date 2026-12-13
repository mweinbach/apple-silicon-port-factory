/* Exercise Shell32 #747 with an actual message-only EDIT and both a
 * built-in desktop folder and a guest IItemNameLimits implementation.
 * No visible windows, dialogs or input synthesis. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define BIND(module, fn)                                         \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(module, #fn); \
    CHECK(p##fn)

typedef HRESULT(WINAPI *LimitInput)(HWND, void *);
typedef HRESULT(WINAPI *DesktopFolder)(void **);
typedef ULONG(WINAPI *Release)(void *);
typedef void *(WINAPI *Allocate)(SIZE_T);
static Allocate allocate;

struct Provider;
struct Limits {
    HRESULT(WINAPI *query)(struct Provider *, const GUID *, void **);
    ULONG(WINAPI *add_ref)(struct Provider *);
    ULONG(WINAPI *release)(struct Provider *);
    HRESULT(WINAPI *valid)(struct Provider *, WCHAR **, WCHAR **);
    HRESULT(WINAPI *maximum)(struct Provider *, const WCHAR *, int *);
};
struct Provider {
    const struct Limits *vtable;
    ULONG references;
    BOOL saw_input;
    BOOL reject;
};

static ULONG WINAPI retain(struct Provider *p) {
    return ++p->references;
}
static ULONG WINAPI drop(struct Provider *p) {
    return --p->references;
}
static HRESULT WINAPI query(struct Provider *p, const GUID *iid, void **out) {
    static const GUID names = {0x1df0d7f1, 0xb267, 0x4d28, {0x8b, 0x10, 0x12, 0xe2, 0x32, 0x02, 0xa5, 0xc4}};
    static const GUID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    if (!iid || !out)
        return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &names, sizeof(GUID)) && memcmp(iid, &unknown, sizeof(GUID)))
        return E_NOINTERFACE;
    *out = p;
    retain(p);
    return S_OK;
}
static HRESULT WINAPI valid(struct Provider *p, WCHAR **allowed, WCHAR **denied) {
    (void)p;
    static const WCHAR digits[] = L"0123456789";
    *denied = NULL;
    *allowed = allocate(sizeof(digits));
    if (!*allowed)
        return E_OUTOFMEMORY;
    memcpy(*allowed, digits, sizeof(digits));
    return S_OK;
}
static HRESULT WINAPI maximum(struct Provider *p, const WCHAR *name, int *limit) {
    if (!name || !limit)
        return E_POINTER;
    p->saw_input = !wcscmp(name, L"Abc");
    if (p->reject)
        return E_NOTIMPL;
    *limit = 4;
    return S_OK;
}
int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(shell && user && ole);
    BIND(user, CreateWindowExW);
    BIND(user, DestroyWindow);
    BIND(user, SendMessageW);
    BIND(user, GetWindowTextW);
    allocate = (void *)GetProcAddress(ole, "CoTaskMemAlloc");
    LimitInput apply = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(747));
    DesktopFolder desktop = (void *)GetProcAddress(shell, "SHGetDesktopFolder");
    CHECK(apply && desktop && allocate);
    CHECK((void *)apply == (void *)GetProcAddress(shell, "SHLimitInputEdit"));
    void *folder = NULL;
    CHECK(desktop(&folder) == S_OK && folder);
    CHECK(apply(NULL, folder) == E_FAIL);
    HWND edit = pCreateWindowExW(0, L"EDIT", L"", 0, 0, 0, 128, 24, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(edit);
    CHECK(apply(edit, folder) == S_OK);
    CHECK(apply(edit, folder) == S_OK);
    Release release = (void *)(*(void ***)folder)[2];
    release(folder);
    LRESULT limit = pSendMessageW(edit, EM_GETLIMITTEXT, 0, 0);
    CHECK(limit > 0 && limit <= 255);
    pSendMessageW(edit, WM_CHAR, 'A', 0);
    pSendMessageW(edit, WM_CHAR, '/', 0);
    pSendMessageW(edit, EM_REPLACESEL, TRUE, (LPARAM)L"b|:c");
    WCHAR text[32];
    CHECK(pGetWindowTextW(edit, text, 32) == 3 && !wcscmp(text, L"Abc"));
    static const struct Limits vtbl = {query, retain, drop, valid, maximum};
    struct Provider p = {&vtbl, 1, FALSE, FALSE};
    CHECK(apply(edit, &p) == S_OK && p.references == 1 && p.saw_input);
    CHECK(pSendMessageW(edit, EM_GETLIMITTEXT, 0, 0) == 4);
    p.reject = TRUE;
    CHECK(apply(edit, &p) == E_NOTIMPL && p.references == 1);
    pSendMessageW(edit, EM_SETSEL, 0, -1);
    pSendMessageW(edit, EM_REPLACESEL, TRUE, (LPARAM)L"abc");
    CHECK(pGetWindowTextW(edit, text, 32) == 3 && !wcscmp(text, L"Abc"));
    pSendMessageW(edit, EM_REPLACESEL, TRUE, (LPARAM)L"1a2b345");
    CHECK(pGetWindowTextW(edit, text, 32) == 4 && !wcscmp(text, L"1234"));
    CHECK(pDestroyWindow(edit));
    CHECK(FreeLibrary(ole) && FreeLibrary(user) && FreeLibrary(shell));
    puts("PASS shell_limit_edit");
    return 0;
}
