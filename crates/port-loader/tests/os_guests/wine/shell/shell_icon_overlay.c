// Run only inside an isolated port-loader guest. Each test registers two
// process-local COM object factories and temporary virtual registry keys.
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>

#define ROOTKEY L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\ShellIconOverlayIdentifiers\\"
#define COMMON_GUID {0x9b, 0xb7, 0xcc, 0x37, 0x7f, 0xa4, 0x33, 0xb0}
#define FLAGS \
    (SHGFI_ICON | SHGFI_SMALLICON | SHGFI_USEFILEATTRIBUTES | SHGFI_ADDOVERLAYS | SHGFI_OVERLAYINDEX)
#define ATTRS (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN)
#define BIND(mod, type, sym, ...)                                       \
    type(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(mod, #sym); \
    CHECK(sym)

typedef struct {
    void **vt;
    ULONG refs;
    LONG group, priority, created, info, calls, fail, unstable;
} Provider;
typedef struct {
    void **vt;
    ULONG refs;
    Provider *obj;
} Factory;
static const GUID objects[] = {{0xd5b2d0a0, 0xb193, 0x4168, COMMON_GUID},
                               {0xd5b2d0a1, 0xb193, 0x4168, COMMON_GUID}};
static const WCHAR *classes[] = {L"{D5B2D0A0-B193-4168-9BB7-CC377FA433B0}",
                                 L"{D5B2D0A1-B193-4168-9BB7-CC377FA433B0}"};
static const WCHAR *keys[] = {ROOTKEY L"shellicon-probe-d5b2d0a0", ROOTKEY L"shellicon-probe-d5b2d0a1"};
static const GUID overlay_iid = {0x0c6c4200, 0xc589, 0x11d0, {0x99, 0x9a, 0, 0xc0, 0x4f, 0xd6, 0x55, 0xe1}};
static const WCHAR source[] = L"C:\\Windows\\System32\\shell32.dll";
static const WCHAR sample[] = L"C:\\OverlayProbe.x";
static int invalid, inside;
static int(WINAPI *lookup)(PCWSTR, int);
static DWORD_PTR(WINAPI *fileinfo)(PCWSTR, DWORD, SHFILEINFOW *, UINT, UINT);
static BOOL(WINAPI *destroy)(HICON);
static BOOL(WINAPI *init)(BOOL);
static BOOL(WINAPI *iconinfo)(HICON, PICONINFO);
static LONG(WINAPI *bits)(HBITMAP, LONG, void *);
static BOOL(WINAPI *discard)(HGDIOBJ);

static ULONG WINAPI addref(Provider *p) {
    return ++p->refs;
}
static ULONG WINAPI release(Provider *p) {
    return --p->refs;
}
static HRESULT WINAPI query(Provider *p, REFIID iid, void **out) {
    if (!out || !iid)
        return E_POINTER;
    *out = NULL;
    if (iid->Data1 > 1 && memcmp(iid, &overlay_iid, sizeof(*iid)))
        return E_NOINTERFACE;
    addref(p);
    *out = p;
    return S_OK;
}
static HRESULT WINAPI create(Factory *f, void *outer, REFIID iid, void **out) {
    if (outer || !f->refs || memcmp(iid, &overlay_iid, sizeof(*iid)))
        return E_NOINTERFACE;
    ++f->obj->created;
    if (f->obj->fail) {
        f->obj->fail = 0;
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    return query(f->obj, iid, out);
}
static HRESULT WINAPI member(Provider *p, PCWSTR file, DWORD attrs) {
    if (inside || !p->refs || !file) {
        ++invalid;
        return E_FAIL;
    }
    ++p->calls;
    if (attrs != ATTRS || wcscmp(file, sample))
        return S_FALSE;
    // Request a base icon recursively. The same handler must not recurse.
    ++inside;
    SHFILEINFOW info = {0};
    if (!fileinfo(file, attrs, &info, sizeof(info), FLAGS) || !info.hIcon || ((UINT)info.iIcon >> 24) != 0 ||
        !destroy(info.hIcon))
        ++invalid;
    --inside;
    return S_OK;
}
static HRESULT WINAPI location(Provider *p, PWSTR file, int cch, int *group, DWORD *flags) {
    if (!p->refs || !file || !group || !flags || cch < (int)(sizeof(source) / 2))
        return E_FAIL;
    ++p->info;
    if (lookup(NULL, 0x0ffffffe) != 2)
        ++invalid;
    memcpy(file, source, sizeof(source));
    *group = p->group + p->unstable;
    *flags = ISIOI_ICONFILE | ISIOI_ICONINDEX;
    return S_OK;
}
static HRESULT WINAPI priority(Provider *p, int *order) {
    if (!p->refs || !order)
        return E_POINTER;
    *order = p->priority;
    return S_OK;
}
static void *objvt[] = {query, addref, release, member, location, priority};
static void *factoryvt[] = {query, addref, release, create};
static Provider objects_impl[] = {{objvt, 0, 3, 70, 0, 0, 0, 1, 0}, {objvt, 0, 4, 10, 0, 0, 0, 0, 0}};
static Factory factories[] = {{factoryvt, 1, &objects_impl[0]}, {factoryvt, 1, &objects_impl[1]}};

static int icon_pixels(UINT flags, DWORD attrs, int slot, DWORD *pixels) {
    SHFILEINFOW info = {0};
    CHECK(fileinfo(sample, attrs, &info, sizeof(info), flags));
    CHECK(info.hIcon && ((UINT)info.iIcon >> 24) == (UINT)slot);
    ICONINFO ico = {0};
    CHECK(iconinfo(info.hIcon, &ico) && ico.hbmMask && ico.hbmColor);
    CHECK(bits(ico.hbmColor, 1024, pixels) == 1024);
    CHECK(discard(ico.hbmColor) && discard(ico.hbmMask));
    CHECK(destroy(info.hIcon));
    return 0;
}

static int exercise(HMODULE shell) {
    BIND(shell, HRESULT, SHLoadNonloadedIconOverlayIdentifiers, void);
    Provider *a = &objects_impl[0], *b = &objects_impl[1];
    CHECK(lookup(source, 3) == -1 && !a->created && !b->created);
    CHECK(SHLoadNonloadedIconOverlayIdentifiers() == S_OK);
    CHECK(!a->created && !b->created);
    int second = lookup(source, 4);
    CHECK(second >= 5 && second <= 15 && b->created == 1 && b->refs == 1);
    CHECK(lookup(source, 3) == -1 && a->created == 1 && !a->refs);
    CHECK(SHLoadNonloadedIconOverlayIdentifiers() == S_OK);
    CHECK(a->created == 1 && b->created == 1);
    int first = lookup(source, 3);
    CHECK(first > second && first <= 15 && a->created == 2 && a->refs == 1);
    CHECK(lookup(source, 4) == second && b->created == 1);
    CHECK(SHLoadNonloadedIconOverlayIdentifiers() == S_OK);
    CHECK(lookup(source, 3) == first && a->created == 2 && b->created == 1);
    DWORD base[256], folder[256], selected[256], unindexed[256];
    CHECK(!icon_pixels(FLAGS, FILE_ATTRIBUTE_NORMAL, 0, base));
    CHECK(!icon_pixels(FLAGS, ATTRS, second, selected));
    CHECK(!icon_pixels(FLAGS & ~SHGFI_OVERLAYINDEX, ATTRS, 0, unindexed));
    CHECK(memcmp(base, selected, sizeof(base)) != 0);
    CHECK(!memcmp(unindexed, selected, sizeof(selected)));
    b->unstable = 1;
    CHECK(!icon_pixels(FLAGS, ATTRS, first, folder));
    CHECK(memcmp(folder, selected, sizeof(folder)) != 0);
    CHECK(!invalid && a->info >= 2 && b->info >= 3 && a->calls >= 1 && b->calls >= 1);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), ole = LoadLibraryW(L"ole32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll"), user = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(shell && ole && adv && user && gdi);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    BIND(ole, HRESULT, CoRegisterClassObject, REFCLSID, void *, DWORD, DWORD, DWORD *);
    BIND(ole, HRESULT, CoRevokeClassObject, DWORD);
    BIND(adv, LONG, RegCreateKeyExW, HKEY, PCWSTR, DWORD, PWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
    BIND(adv, LONG, RegSetValueExW, HKEY, PCWSTR, DWORD, DWORD, const BYTE *, DWORD);
    BIND(adv, LONG, RegCloseKey, HKEY);
    BIND(adv, LONG, RegDeleteKeyW, HKEY, PCWSTR);
    lookup = (void *)GetProcAddress(shell, "SHGetIconOverlayIndexW");
    fileinfo = (void *)GetProcAddress(shell, "SHGetFileInfoW");
    destroy = (void *)GetProcAddress(user, "DestroyIcon");
    iconinfo = (void *)GetProcAddress(user, "GetIconInfo");
    bits = (void *)GetProcAddress(gdi, "GetBitmapBits");
    discard = (void *)GetProcAddress(gdi, "DeleteObject");
    init = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(660));
    CHECK(lookup && fileinfo && destroy && iconinfo && bits && discard && init);
    CHECK(SUCCEEDED(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED)));
    CHECK(lookup(NULL, 0x0ffffffe) == 2);
    DWORD cookies[2] = {0, 0};
    int created[2] = {0, 0}, failure = 0;
    for (int i = 0; i < 2; i++) {
        if (CoRegisterClassObject(&objects[i], &factories[i], CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
                                  &cookies[i]) != S_OK) {
            failure = 1;
            break;
        }
        HKEY key = NULL;
        DWORD disp = 0;
        if (RegCreateKeyExW(HKEY_LOCAL_MACHINE, keys[i], 0, NULL, REG_OPTION_VOLATILE, KEY_READ | KEY_WRITE,
                            NULL, &key, &disp)) {
            failure = 2;
            break;
        }
        created[i] = (disp == REG_CREATED_NEW_KEY);
        if (!created[i] || RegSetValueExW(key, L"", 0, REG_SZ, (const BYTE *)classes[i],
                                          (DWORD)(wcslen(classes[i]) + 1) * 2))
            failure = 3;
        if (RegCloseKey(key))
            failure = 4;
        if (failure)
            break;
    }
    if (!failure)
        failure = exercise(shell);
    for (int i = 1; i >= 0; i--) {
        if (created[i] && RegDeleteKeyW(HKEY_LOCAL_MACHINE, keys[i]))
            failure = 5;
        if (cookies[i] && CoRevokeClassObject(cookies[i]) != S_OK)
            failure = 6;
    }
    CHECK(init(FALSE));
    CHECK(!objects_impl[0].refs && !objects_impl[1].refs);
    CHECK(factories[0].refs == 1 && factories[1].refs == 1);
    CHECK(lookup(source, 3) == -1 && lookup(source, 4) == -1);
    CoUninitialize();
    if (failure)
        fprintf(stderr, "overlay test/setup/cleanup error %d\n", failure);
    CHECK(!failure);
    puts("shell_icon_overlay ok");
    puts("PASS shell_icon_overlay");
    return 0;
}
