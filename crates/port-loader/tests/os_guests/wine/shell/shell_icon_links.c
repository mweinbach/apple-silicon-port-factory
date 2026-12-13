// Isolated Win64 guest. The sole fixture uses CREATE_NEW in guest TEMP.
// Binary layout from MS-SHLLINK sections 2.1, 2.2, 2.4 and 2.5. The
// shortcut is read only as icon metadata. Nothing invokes its target.
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>

#define BIND(module, ret, sym, ...)                                       \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(module, #sym); \
    CHECK(sym)
#define GUIDID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const IID iid_w = GUIDID(0x214fa), iid_a = GUIDID(0x214eb), link = GUIDID(0x21401);
typedef struct {
    HRESULT(WINAPI *query)(void *, REFIID, void **);
    ULONG(WINAPI *addref)(void *), (WINAPI * release)(void *);
    HRESULT(WINAPI *location)(void *, UINT, void *, UINT, int *, UINT *);
    HRESULT(WINAPI *extract)(void *, const void *, UINT, HICON *, HICON *, UINT);
} Extract;

static DWORD fixture(BYTE *data) {
    DWORD header = 0x4c, flags = 0xe5, show = SW_SHOWNORMAL;
    int group = -4;
    memcpy(data, &header, 4);
    memcpy(data + 4, &link, sizeof(link));
    memcpy(data + 20, &flags, 4);
    memcpy(data + 56, &group, 4);
    memcpy(data + 60, &show, 4);
    // One IDList terminal and three counted Unicode strings.
    BYTE *out = data + header;
    *out = 2;
    out += 4;
    static const WCHAR *texts[] = {L"Sample", L"--unused", L"%SystemRoot%\\system32\\shell32.dll"};
    for (unsigned i = 0; i < 3; i++) {
        WORD count = (WORD)wcslen(texts[i]);
        memcpy(out, &count, 2);
        memcpy(out + 2, texts[i], count * 2);
        out += 2 + count * 2;
    }
    return (DWORD)(out - data) + 4;
}

static int exercise(PCWSTR name) {
    HMODULE sh = LoadLibraryW(L"shell32.dll"), user = LoadLibraryW(L"user32.dll");
    HMODULE util = LoadLibraryW(L"shlwapi.dll");
    CHECK(sh && user && util);
    BIND(sh, DWORD_PTR, SHGetFileInfoW, PCWSTR, DWORD, SHFILEINFOW *, UINT, UINT);
    BIND(sh, HRESULT, SHCreateFileExtractIconW, PCWSTR, DWORD, REFIID, void **);
    BIND(sh, HRESULT, SHDefExtractIconW, PCWSTR, int, UINT, HICON *, HICON *, UINT);
    BIND(user, BOOL, DestroyIcon, HICON);
    BOOL(WINAPI * equal)(HICON, HICON) = (void *)GetProcAddress(util, MAKEINTRESOURCEA(548));
    CHECK(equal);
    WCHAR expected[MAX_PATH];
    const WCHAR dll[] = L"\\shell32.dll";
    UINT n = GetSystemDirectoryW(expected, MAX_PATH);
    CHECK(n && n + sizeof(dll) / 2 < MAX_PATH);
    memcpy(expected + n, dll, sizeof(dll));

    SHFILEINFOW result = {0};
    CHECK(SHGetFileInfoW(name, FILE_ATTRIBUTE_NORMAL, &result, sizeof(result),
                         SHGFI_USEFILEATTRIBUTES | SHGFI_ICONLOCATION) == 1);
    CHECK(result.iIcon == 0 && !wcscmp(result.szDisplayName, expected));
    CHECK(SHGetFileInfoW(name, 0, &result, sizeof(result), SHGFI_ICONLOCATION) == 1);
    CHECK(result.iIcon == -4 && !wcscmp(result.szDisplayName, expected));
    CHECK(SHGetFileInfoW(name, 0, &result, sizeof(result),
                         SHGFI_ICON | SHGFI_SMALLICON | SHGFI_OVERLAYINDEX) == 1);
    CHECK((result.iIcon >> 24) == 2 && result.hIcon && DestroyIcon(result.hIcon));

    void *wide = NULL, *ansi = NULL;
    CHECK(SHCreateFileExtractIconW(name, 0, &iid_w, &wide) == S_OK && wide);
    const Extract *w = *(const Extract **)wide;
    CHECK(w->query(wide, &iid_a, &ansi) == S_OK && ansi);
    const Extract *a = *(const Extract **)ansi;
    int group = 0;
    UINT flags = ~0u;
    WCHAR source[MAX_PATH];
    CHECK(w->location(wide, GIL_DEFAULTICON, source, MAX_PATH, &group, &flags) == S_OK);
    CHECK(group == 0 && flags == 0 && !wcscmp(source, expected));
    CHECK(w->location(wide, 0, source, MAX_PATH, &group, &flags) == S_OK);
    CHECK(group == -4 && flags == 0 && !wcscmp(source, expected));
    char narrow[MAX_PATH];
    CHECK(a->location(ansi, 0, narrow, MAX_PATH, &group, &flags) == S_OK && group == -4);
    HICON big = NULL, small = NULL, direct = NULL, tiny = NULL, from_a = NULL;
    UINT sizes = MAKELONG(39, 15);
    CHECK(w->extract(wide, source, (UINT)group, &big, &small, sizes) == S_OK && big && small);
    CHECK(a->extract(ansi, narrow, (UINT)group, &from_a, NULL, sizes) == S_OK && from_a);
    CHECK(SHDefExtractIconW(expected, group, 0, &direct, &tiny, sizes) == S_OK && direct && tiny);
    CHECK(big != direct && from_a != direct && small != tiny);
    CHECK(equal(big, direct) && equal(from_a, direct) && equal(small, tiny) && !equal(big, tiny));
    HICON untouched = small;
    CHECK(w->extract(wide, L"relative.ico", 0, &untouched, NULL, 32) == E_FAIL && untouched == small);
    CHECK(DestroyIcon(from_a) && DestroyIcon(big) && DestroyIcon(small));
    CHECK(DestroyIcon(direct) && DestroyIcon(tiny));
    CHECK(a->release(ansi) == 1 && w->release(wide) == 0);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    WCHAR file[MAX_PATH];
    const WCHAR leaf[] = L"PortProbe-4761ed39.lnk";
    DWORD n = GetTempPathW(MAX_PATH, file);
    CHECK(n && n + sizeof(leaf) / 2 < MAX_PATH);
    memcpy(file + n, leaf, sizeof(leaf));
    BYTE bytes[512] = {0};
    DWORD length = fixture(bytes), written = 0;
    CHECK(length <= sizeof(bytes));
    HANDLE h = CreateFileW(file, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    int fail = !WriteFile(h, bytes, length, &written, NULL) || written != length;
    if (!CloseHandle(h))
        fail = 1;
    if (!fail)
        fail = exercise(file);
    CHECK(DeleteFileW(file));
    CHECK(!fail);
    puts("shell_icon_links ok");
    puts("PASS shell_icon_links");
    return 0;
}
