// Run only under the isolated port-loader guest. This uses CREATE_NEW in
// the guest TEMP directory and a unique class in the virtual registry.
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#include <stddef.h>

#define BIND(mod, ret, sym, ...)                                       \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(mod, #sym); \
    CHECK(sym)
#define ID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
#define EXT L".icon-probe-a91b9247"
#define PROG L"PortProbe.IconHandler.a91b9247"
#define DLL L"C:\\Windows\\System32\\shell32.dll"

// A literal registry path preserves the registrant's spelling. The shell's
// fallback path uses the system directory returned by this Windows guest.
static int system_icon_path(PCWSTR actual) {
    WCHAR expected[MAX_PATH];
    static const WCHAR leaf[] = L"\\shell32.dll";
    UINT n = GetSystemDirectoryW(expected, MAX_PATH);
    if (!n || n + sizeof(leaf) / 2 > MAX_PATH)
        return 0;
    memcpy(expected + n, leaf, sizeof(leaf));
    return wcscmp(actual, expected) == 0;
}

#define CLASS L"{A91B9247-673B-4AB9-A51D-CE5BB949A6D4}"
#define LOCATION SHGFI_ICONLOCATION
#define PICTURE (SHGFI_ICON | SHGFI_SMALLICON)
#define TOKEN L"opaque:item"
static const CLSID clsid = {0xa91b9247, 0x673b, 0x4ab9, {0xa5, 0x1d, 0xce, 0x5b, 0xb9, 0x49, 0xa6, 0xd4}};
static const IID iid_file = ID(0x10b), iid_w = ID(0x214fa), iid_a = ID(0x214eb);
static const IID init_file = {0xb7d14566, 0x0509, 0x4cce, {0xa7, 0x1f, 0x0a, 0x55, 0x42, 0x33, 0xbd, 0x9b}};
static const IID init_item = {0x7f73be3f, 0xfb79, 0x493c, {0xa6, 0xc7, 0x7e, 0xe1, 0x4e, 0x24, 0x58, 0x41}};
static const IID init_stream = {0xb824b49d, 0x22ac, 0x4161, {0xac, 0x8a, 0x99, 0x16, 0xe8, 0xfa, 0x3f, 0x7f}};
static void(WINAPI *release_name)(void *);
static WCHAR sample[MAX_PATH];
static DWORD_PTR(WINAPI *info)(PCWSTR, DWORD, SHFILEINFOW *, UINT, UINT);
static BOOL(WINAPI *destroy)(HICON);
static BOOL(WINAPI *reset_icons)(BOOL);
static HRESULT(WINAPI *draw)(PCWSTR, int, UINT, HICON *, HICON *, UINT);
static HCURSOR(WINAPI *load_cursor)(HINSTANCE, PCWSTR);
static void(WINAPI *update)(PCWSTR, int, UINT, int);
static int(WINAPI *handle_update)(PCIDLIST_ABSOLUTE);
static BOOL(WINAPI *equal)(HICON, HICON);
static int updating, changed;

enum {
    ORDINARY,
    HANDLER_OPAQUE,
    ANSI,
    DEFAULT_ICON,
    LOAD_FAIL,
    BAD_LOCATION,
    NO_CACHE,
    RELOAD,
    CURSOR,
    WITH_SHIELD,
    INIT_PATH,
    INIT_ITEM,
    INIT_STREAM,
    INIT_ALL,
    INIT_FAIL
};
typedef struct {
    void **vt;
} Interface;
static Interface factory, persist, wide, narrow, by_path, by_item, by_stream;
static ULONG factory_refs = 1, refs, loads, creates, locations, extracts, nested, invalid;
static int loaded, mode, inside;

static ULONG WINAPI addref(Interface *obj) {
    if (obj == &factory)
        return ++factory_refs;
    return ++refs;
}
static ULONG WINAPI release(Interface *obj) {
    if (obj == &factory)
        return --factory_refs;
    if (!refs)
        ++invalid;
    if (!--refs) {
        loaded = 0;
        if (inside)
            ++invalid;
        else {
            // Final Release can call into SHELL32 before the outer caller's
            // output is committed. It must not create another icon handler.
            inside = 1;
            SHFILEINFOW inner = {0};
            if (!info(sample, 0, &inner, sizeof(inner), LOCATION) || inner.iIcon != 0 ||
                !system_icon_path(inner.szDisplayName))
                ++invalid;
            ++nested;
            inside = 0;
        }
    }
    return refs;
}
static HRESULT WINAPI query(Interface *obj, REFIID iid, void **out) {
    if (!iid || !out)
        return E_POINTER;
    *out = NULL;
    if (obj == &factory) {
        if (iid->Data1 <= 1)
            *out = &factory;
    } else if (!iid->Data1 || (mode < INIT_PATH && !memcmp(iid, &iid_file, sizeof(*iid))))
        *out = &persist;
    else if ((mode == INIT_PATH || mode >= INIT_ALL) && !memcmp(iid, &init_file, sizeof(*iid)))
        *out = &by_path;
    else if ((mode == INIT_ITEM || mode >= INIT_ALL) && !memcmp(iid, &init_item, sizeof(*iid)))
        *out = &by_item;
    else if (mode >= INIT_STREAM && !memcmp(iid, &init_stream, sizeof(*iid)))
        *out = &by_stream;
    else if (mode != ANSI && !memcmp(iid, &iid_w, sizeof(*iid)))
        *out = &wide;
    else if (!memcmp(iid, &iid_a, sizeof(*iid)))
        *out = &narrow;
    if (!*out)
        return E_NOINTERFACE;
    addref(*out);
    return S_OK;
}
static HRESULT WINAPI create(Interface *obj, void *outer, REFIID iid, void **out) {
    if (inside || obj != &factory || !factory_refs || refs || loaded || outer) {
        ++invalid;
        return E_FAIL;
    }
    if (mode >= INIT_PATH && !memcmp(iid, &iid_file, sizeof(*iid))) {
        *out = NULL;
        return E_NOINTERFACE;
    }
    if (mode >= INIT_PATH ? iid->Data1 != 0 : memcmp(iid, &iid_file, sizeof(*iid)) != 0) {
        ++invalid;
        return E_FAIL;
    }
    ++creates;
    return query(&persist, iid, out);
}
static HRESULT WINAPI load(Interface *obj, PCWSTR path, DWORD access) {
    if (obj != &persist || !refs || loaded || access != STGM_READ || wcscmp(path, sample)) {
        ++invalid;
        return E_FAIL;
    }
    ++loads;
    if (mode == LOAD_FAIL)
        return E_ACCESSDENIED;
    loaded = 1;
    return S_OK;
}
static HRESULT WINAPI initialize(Interface *obj, void *input, DWORD access) {
    if (!input || !refs || loaded || access != STGM_READ) {
        ++invalid;
        return E_FAIL;
    }
    ++loads;
    if (mode == INIT_PATH && obj == &by_path) {
        if (wcscmp(input, sample))
            ++invalid;
    } else if (mode == INIT_ITEM && obj == &by_item) {
        IShellItem *item = input;
        PWSTR name = NULL;
        if (item->lpVtbl->GetDisplayName(item, SIGDN_FILESYSPATH, &name) != S_OK || !name ||
            wcscmp(name, sample))
            ++invalid;
        if (name)
            release_name(name);
    } else if (mode >= INIT_STREAM && obj == &by_stream) {
        IStream *stream = input;
        char bytes[4] = {0};
        ULONG count = 0;
        if (stream->lpVtbl->Read(stream, bytes, 4, &count) != S_OK || count != 4 || memcmp(bytes, "icon", 4))
            ++invalid;
        if (stream->lpVtbl->Write(stream, "x", 1, NULL) != STG_E_ACCESSDENIED)
            ++invalid;
    } else {
        ++invalid;
        return E_FAIL;
    }
    if (mode == INIT_FAIL)
        return E_ACCESSDENIED;
    loaded = 1;
    return invalid ? E_FAIL : S_OK;
}
static int token_group(void) {
    return 9000 + (mode == WITH_SHIELD ? HANDLER_OPAQUE : mode);
}
static HRESULT WINAPI locate(Interface *obj, UINT request, void *out, UINT cap, int *group, UINT *flags) {
    if (!loaded || !refs || !out || !group || !flags || cap < MAX_PATH ||
        obj != (mode == ANSI ? &narrow : &wide)) {
        ++invalid;
        return E_FAIL;
    }
    ++locations;
    if (mode == BAD_LOCATION)
        return E_FAIL;
    if (mode == DEFAULT_ICON)
        return S_FALSE;
    if (mode == ORDINARY || mode == NO_CACHE) {
        memcpy(out, DLL, sizeof(DLL));
        *group = (request & GIL_OPENICON) ? -5 : -8240;
        *flags = (mode == NO_CACHE) ? GIL_DONTCACHE : 0;
    } else {
        if (mode == ANSI)
            memcpy(out, "\xffopaque:ansi", sizeof("\xffopaque:ansi"));
        else
            memcpy(out, TOKEN, sizeof(TOKEN));
        *group = token_group();
        *flags = GIL_NOTFILENAME | (mode == WITH_SHIELD ? GIL_SHIELD : 0);
    }
    return S_OK;
}
static HRESULT WINAPI extract(Interface *obj, const void *name, UINT group, HICON *big, HICON *small,
                              UINT dim) {
    if (!loaded || !refs || obj != (mode == ANSI ? &narrow : &wide) || !big || small || !LOWORD(dim)) {
        ++invalid;
        return E_FAIL;
    }
    ++extracts;
    if (mode == ORDINARY) {
        if ((int)group != -8240 || wcscmp(name, DLL))
            ++invalid;
        return S_FALSE;
    }
    if (group != (UINT)token_group() ||
        (mode == ANSI ? strcmp(name, "\xffopaque:ansi") : wcscmp(name, TOKEN))) {
        ++invalid;
        return E_FAIL;
    }
    if (mode == RELOAD && !reset_icons(FALSE))
        ++invalid;
    if (mode == CURSOR) {
        *big = (HICON)load_cursor(NULL, MAKEINTRESOURCEW(32512));
        if (!*big)
            ++invalid;
        return S_OK;
    }
    if (updating) {
        // Reentrant calls during Extract cannot recursively load a
        // handler, even with the exact original token and cached index.
        inside = 1;
        update(TOKEN, token_group(), GIL_NOTFILENAME, updating);
        inside = 0;
    }
    return draw(DLL, changed ? -4 : -3, 0, big, small, dim);
}
static void *factoryvt[] = {query, addref, release, create};
static void *persistvt[] = {query, addref, release, NULL, NULL, load};
static void *extractvt[] = {query, addref, release, locate, extract};
static void *initvt[] = {query, addref, release, initialize};
static Interface by_path = {initvt}, by_item = {initvt}, by_stream = {initvt};
static Interface factory = {factoryvt}, persist = {persistvt}, wide = {extractvt}, narrow = {extractvt};

static int exercise(void) {
    SHFILEINFOW out = {0};
    CHECK(info(sample, 0, &out, sizeof(out), LOCATION | SHGFI_OPENICON) == 1);
    CHECK(out.iIcon == -5 && !wcscmp(out.szDisplayName, DLL) && !extracts);
    CHECK(creates == 1 && loads == 1 && locations == 1 && nested == 1 && !invalid && !refs);
    CHECK(info(sample, 0, &out, sizeof(out), PICTURE) == 1 && out.hIcon && out.iIcon > 0);
    CHECK(destroy(out.hIcon) && extracts == 1);

    mode = HANDLER_OPAQUE;
    CHECK(!info(sample, 0, &out, sizeof(out), LOCATION));
    CHECK(info(sample, 0, &out, sizeof(out), PICTURE) == 1 && out.hIcon && extracts > 1);
    int first = out.iIcon;
    CHECK(first > 0 && destroy(out.hIcon));
    ULONG calls = extracts;
    CHECK(info(sample, 0, &out, sizeof(out), PICTURE) == 1 && out.hIcon && out.iIcon == first);
    CHECK(extracts == calls);
    HICON prior = out.hIcon;
    SHChangeUpdateImageIDList packet = {0};
    packet.cb = (USHORT)(offsetof(SHChangeUpdateImageIDList, szName) + sizeof(TOKEN));
    packet.iIconIndex = token_group();
    packet.iCurIndex = first;
    packet.uFlags = GIL_NOTFILENAME;
    packet.dwProcessID = GetCurrentProcessId();
    memcpy(packet.szName, TOKEN, sizeof(TOKEN));
    CHECK(handle_update((PCIDLIST_ABSOLUTE)&packet) == first);
    ++packet.dwProcessID;
    CHECK(handle_update((PCIDLIST_ABSOLUTE)&packet) == -1);
    ULONG before = creates;
    update(L"Opaque:item", token_group(), GIL_NOTFILENAME, first);
    update(TOKEN, token_group() + 1, GIL_NOTFILENAME, first);
    update(TOKEN, token_group(), GIL_NOTFILENAME | GIL_SIMULATEDOC, first);
    update(TOKEN, token_group(), 0, first);
    CHECK(creates == before && extracts == calls);
    // The provider is still registered but changed its presentation.
    // Reacquisition must reject the changed rendering flags.
    mode = WITH_SHIELD;
    update(TOKEN, token_group(), GIL_NOTFILENAME, first);
    CHECK(creates == before + 1 && extracts == calls);
    mode = HANDLER_OPAQUE;
    changed = 1;
    updating = first;
    update(TOKEN, token_group(), GIL_NOTFILENAME, first);
    updating = 0;
    CHECK(creates == before + 2 && extracts > calls && !refs && !invalid);
    calls = extracts;
    CHECK(info(sample, 0, &out, sizeof(out), PICTURE) == 1 && out.hIcon && out.iIcon == first);
    CHECK(!equal(prior, out.hIcon) && destroy(prior) && destroy(out.hIcon) && extracts == calls);
    changed = 0;
    mode = WITH_SHIELD;
    CHECK(info(sample, 0, &out, sizeof(out), PICTURE) == 1 && out.hIcon && out.iIcon != first);
    CHECK(destroy(out.hIcon) && extracts > calls);
    calls = extracts;
    mode = ANSI;
    CHECK(info(sample, 0, &out, sizeof(out), PICTURE) == 1 && out.hIcon && out.iIcon != first);
    CHECK(destroy(out.hIcon) && extracts > calls);
    mode = DEFAULT_ICON;
    CHECK(info(sample, 0, &out, sizeof(out), LOCATION) == 1 && out.iIcon == 0 &&
          system_icon_path(out.szDisplayName));
    mode = LOAD_FAIL;
    calls = locations;
    CHECK(!info(sample, 0, &out, sizeof(out), PICTURE) && !out.hIcon && locations == calls);
    mode = BAD_LOCATION;
    CHECK(!info(sample, 0, &out, sizeof(out), PICTURE) && !out.hIcon);
    mode = NO_CACHE;
    calls = extracts;
    CHECK(info(sample, 0, &out, sizeof(out), LOCATION) == 1 && out.iIcon == -8240);
    CHECK(!info(sample, 0, &out, sizeof(out), PICTURE) && !out.hIcon && extracts == calls);
    mode = CURSOR;
    CHECK(!info(sample, 0, &out, sizeof(out), PICTURE) && !out.hIcon);
    mode = RELOAD;
    CHECK(!info(sample, 0, &out, sizeof(out), PICTURE) && !out.hIcon);
    mode = HANDLER_OPAQUE;
    CHECK(info(sample, 0, &out, sizeof(out), PICTURE) == 1 && out.hIcon);
    CHECK(destroy(out.hIcon) && !refs && !invalid);
    for (mode = INIT_PATH; mode <= INIT_ALL; mode++) {
        CHECK(info(sample, 0, &out, sizeof(out), PICTURE) == 1 && out.hIcon);
        CHECK(destroy(out.hIcon) && !refs && !invalid);
    }
    mode = INIT_FAIL;
    calls = locations;
    CHECK(!info(sample, 0, &out, sizeof(out), PICTURE) && !out.hIcon);
    CHECK(locations == calls && creates == loads && nested == creates && !refs && !invalid);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), ole = LoadLibraryW(L"ole32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll"), user = LoadLibraryW(L"user32.dll");
    CHECK(shell && ole && adv && user);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    BIND(ole, HRESULT, CoRegisterClassObject, REFCLSID, void *, DWORD, DWORD, DWORD *);
    BIND(ole, HRESULT, CoRevokeClassObject, DWORD);
    BIND(adv, LONG, RegCreateKeyExW, HKEY, PCWSTR, DWORD, PWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
    BIND(adv, LONG, RegSetValueExW, HKEY, PCWSTR, DWORD, DWORD, const BYTE *, DWORD);
    BIND(adv, LONG, RegCloseKey, HKEY);
    BIND(adv, LONG, RegDeleteKeyW, HKEY, PCWSTR);
    info = (void *)GetProcAddress(shell, "SHGetFileInfoW");
    destroy = (void *)GetProcAddress(user, "DestroyIcon");
    reset_icons = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(660));
    draw = (void *)GetProcAddress(shell, "SHDefExtractIconW");
    load_cursor = (void *)GetProcAddress(user, "LoadCursorW");
    release_name = (void *)GetProcAddress(ole, "CoTaskMemFree");
    update = (void *)GetProcAddress(shell, "SHUpdateImageW");
    handle_update = (void *)GetProcAddress(shell, "SHHandleUpdateImage");
    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    CHECK(shlwapi);
    equal = (void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(548));
    CHECK(info && destroy && reset_icons && draw && load_cursor && release_name);
    CHECK(update && handle_update && equal);

    const WCHAR test_name[] = L"PortProbe-a91b9247" EXT;
    DWORD len = GetTempPathW(MAX_PATH, sample);
    CHECK(len > 0 && len + sizeof(test_name) / 2 < MAX_PATH);
    memcpy(sample + len, test_name, sizeof(test_name));
    HANDLE file = CreateFileW(sample, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    DWORD length = 0;
    int failure = WriteFile(file, "icon", 4, &length, NULL) && length == 4 ? 0 : 1;
    if (!CloseHandle(file))
        failure = 1;
    const WCHAR *keys[] = {EXT, PROG, PROG L"\\DefaultIcon", PROG L"\\shellex",
                           PROG L"\\shellex\\IconHandler"};
    const WCHAR *values[] = {PROG, NULL, L"%1", NULL, CLASS};
    DWORD created[5] = {0}, cookie = 0;
    HRESULT initialized = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
    if (FAILED(initialized))
        failure = 2;
    for (int i = 0; i < 5 && !failure; ++i) {
        HKEY key = NULL;
        if (RegCreateKeyExW(HKEY_CLASSES_ROOT, keys[i], 0, NULL, REG_OPTION_VOLATILE, KEY_READ | KEY_WRITE,
                            NULL, &key, &created[i])) {
            failure = 3;
            break;
        }
        if (created[i] != REG_CREATED_NEW_KEY ||
            (values[i] && RegSetValueExW(key, L"", 0, REG_SZ, (const BYTE *)values[i],
                                         (DWORD)(wcslen(values[i]) + 1) * 2)))
            failure = 4;
        if (RegCloseKey(key))
            failure = 5;
    }
    if (!failure) {
        SHFILEINFOW value = {0};
        if (!info(sample, FILE_ATTRIBUTE_NORMAL, &value, sizeof(value), LOCATION | SHGFI_USEFILEATTRIBUTES) ||
            value.iIcon != 0 || !system_icon_path(value.szDisplayName))
            failure = 6;
        if (info(sample, 0, &value, sizeof(value), PICTURE) || value.hIcon)
            failure = 7;
    }
    if (!failure &&
        CoRegisterClassObject(&clsid, &factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE, &cookie) != S_OK)
        failure = 8;
    if (!failure)
        failure = exercise();
    if (cookie && CoRevokeClassObject(cookie) != S_OK)
        failure = 9;
    if (SUCCEEDED(initialized))
        CoUninitialize();
    for (int i = 4; i >= 0; --i) {
        if (created[i] == REG_CREATED_NEW_KEY && RegDeleteKeyW(HKEY_CLASSES_ROOT, keys[i]))
            failure = 10;
    }
    if (!DeleteFileW(sample))
        failure = 11;
    if (failure)
        fprintf(stderr, "handler error %d, counts %lu %lu %lu %lu %lu, invalid %lu\n", failure, creates,
                loads, locations, extracts, nested, invalid);
    CHECK(!failure && factory_refs == 1 && !refs);
    puts("shell_icon_handler ok");
    puts("PASS shell_icon_handler");
    return 0;
}
