// Self-contained x64 guest for SHELL32 icon extraction and its COM bridge.
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#include <stddef.h>

#define BIND(module, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)
#define ORD(module, symbol, number) \
    CHECK((void *)symbol == (void *)GetProcAddress(module, MAKEINTRESOURCEA(number)))

// MinGW's C form of IExtractIconW omits the inherited IUnknown methods.
// Spell out the complete layout so the guest calls slots 3 and 4.
typedef struct {
    HRESULT(WINAPI *query)(void *, REFIID, void **);
    ULONG(WINAPI *addref)(void *);
    ULONG(WINAPI *release)(void *);
    HRESULT(WINAPI *location)(void *, UINT, PWSTR, UINT, int *, UINT *);
    HRESULT(WINAPI *extract)(void *, PCWSTR, UINT, HICON *, HICON *, UINT);
} ExtractVtbl;

static int dimensions(HMODULE user, HMODULE gdi, HICON icon, LONG size) {
    BIND(user, BOOL, GetIconInfo, HICON, PICONINFO);
    BIND(gdi, int, GetObjectW, HGDIOBJ, int, LPVOID);
    BIND(gdi, BOOL, DeleteObject, HGDIOBJ);
    ICONINFO info = {0};
    CHECK(GetIconInfo(icon, &info));
    CHECK(info.fIcon && info.hbmMask && info.hbmColor);
    BITMAP bm = {0};
    CHECK(GetObjectW(info.hbmMask, sizeof(bm), &bm) == sizeof(bm));
    CHECK(bm.bmWidth == size && bm.bmHeight == size && bm.bmBitsPixel == 1);
    CHECK(DeleteObject(info.hbmMask));
    CHECK(DeleteObject(info.hbmColor));
    return 0;
}

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(shell && user && gdi);
    BIND(user, BOOL, DestroyIcon, HICON);
    BIND(user, HICON, LoadIconW, HINSTANCE, LPCWSTR);
    BIND(user, HANDLE, LoadImageW, HINSTANCE, LPCWSTR, UINT, int, int, UINT);
    BIND(shell, int, SHGetIconOverlayIndexW, LPCWSTR, int);
    BIND(shell, int, SHHandleUpdateImage, LPCITEMIDLIST);
    BIND(shell, HICON, DuplicateIcon, HINSTANCE, HICON);
    BIND(shell, HICON, ExtractAssociatedIconExW, HINSTANCE, PWSTR, WORD *, WORD *);
    BIND(shell, HRESULT, SHDefExtractIconW, LPCWSTR, int, UINT, HICON *, HICON *, UINT);
    BIND(shell, HRESULT, SHDefExtractIconA, LPCSTR, int, UINT, HICON *, HICON *, UINT);
    BIND(shell, UINT, SHExtractIconsW, LPCWSTR, int, int, int, HICON *, UINT *, UINT, UINT);
    BIND(shell, UINT, ExtractIconExW, LPCWSTR, int, HICON *, HICON *, UINT);
    BIND(shell, HRESULT, SHGetStockIconInfo, SHSTOCKICONID, UINT, SHSTOCKICONINFO *);
    BIND(shell, int, Shell_GetCachedImageIndexW, LPCWSTR, int, UINT);
    BIND(shell, HRESULT, SHCreateFileExtractIconW, LPCWSTR, DWORD, REFIID, void **);
    ORD(shell, SHDefExtractIconA, 3);
    ORD(shell, SHDefExtractIconW, 6);
    ORD(shell, SHCreateFileExtractIconW, 743);
    ORD(shell, SHHandleUpdateImage, 193);
    CHECK(GetProcAddress(shell, MAKEINTRESOURCEA(130)));
    CHECK(!GetProcAddress(shell, "DAD_DragEnter"));

    UINT groups = ExtractIconExW(L"shell32.dll", -1, NULL, NULL, 0);
    CHECK(groups > 4 && groups != UINT_MAX);
    CHECK(groups == SHExtractIconsW(L"shell32.dll", 0, 0, 0, NULL, NULL, 0, 0));
    UINT ids[] = {0, 0, 0xfeed};
    CHECK(SHExtractIconsW(L"shell32.dll", -4, MAKELONG(24, 16), MAKELONG(24, 16), NULL, ids, 2, 0) == 2);
    CHECK(ids[0] == 4 && ids[1] == 4 && ids[2] == 0xfeed);

    WCHAR associated[MAX_PATH] = L"shell32.dll";
    WORD group = 0, resource = 8240;
    HICON specific = ExtractAssociatedIconExW(NULL, associated, &group, &resource);
    CHECK(specific && resource == 8240 && group > 0 && group < groups);
    CHECK(!wcscmp(associated, L"shell32.dll"));
    CHECK(SHExtractIconsW(associated, group, 32, 32, NULL, ids, 1, 0) == 1 && ids[0] == resource);
    CHECK(DestroyIcon(specific));
    group = 3;
    resource = 0xffff;
    specific = ExtractAssociatedIconExW(NULL, associated, &group, &resource);
    CHECK(specific && group == 3 && resource == 4 && DestroyIcon(specific));
    CHECK(!ExtractAssociatedIconExW(NULL, associated, &group, &group) && group == 3);

    // Make both HICON output slots deliberately unaligned. The sixth
    // argument carries both requested sizes through the stack bridge.
    BYTE buf[2 * sizeof(HICON) + 2];
    memset(buf, 0x57, sizeof(buf));
    CHECK(SHDefExtractIconW(L"shell32.dll", -4, 0, (HICON *)(buf + 1), (HICON *)(buf + 1 + sizeof(HICON)),
                            MAKELONG(24, 16)) == S_OK);
    CHECK(buf[0] == 0x57 && buf[sizeof(buf) - 1] == 0x57);
    HICON large = NULL, small = NULL;
    memcpy(&large, buf + 1, sizeof(large));
    memcpy(&small, buf + 1 + sizeof(large), sizeof(small));
    CHECK(large && small && large != small);
    HICON copy = DuplicateIcon(NULL, large);
    CHECK(copy && copy != large && DestroyIcon(large));
    CHECK(dimensions(user, gdi, copy, 24) == 0);
    CHECK(dimensions(user, gdi, small, 16) == 0);
    CHECK(DestroyIcon(copy) && DestroyIcon(small));
    large = (HICON)(UINT_PTR)0x1234;
    CHECK(SHDefExtractIconA("shell32.dll", -9999, 0, &large, NULL, 32) == S_FALSE);
    CHECK(large == (HICON)(UINT_PTR)0x1234);

    SHSTOCKICONINFO stock = {0};
    CHECK(SHGetStockIconInfo(SIID_FOLDER, 0, &stock) == E_INVALIDARG);
    stock.cbSize = sizeof(stock);
    CHECK(SHGetStockIconInfo(SIID_FOLDER, SHGSI_SMALLICON | SHGSI_SYSICONINDEX | SHGSI_ICON, &stock) == S_OK);
    CHECK(stock.iIcon == -4 && stock.iSysImageIndex >= 0 && stock.szPath[0]);
    CHECK(Shell_GetCachedImageIndexW(stock.szPath, stock.iIcon, 0) == stock.iSysImageIndex);
    CHECK(dimensions(user, gdi, stock.hIcon, 16) == 0);
    CHECK(DestroyIcon(stock.hIcon));
    CHECK(ExtractIconExW(stock.szPath, -1, NULL, NULL, 0) == groups);
    HMODULE builtin = GetModuleHandleW(L"shell32.dll");
    CHECK(builtin == shell);
    HICON shared = LoadIconW(builtin, MAKEINTRESOURCEW(-stock.iIcon));
    CHECK(shared && dimensions(user, gdi, shared, 32) == 0);
    CHECK(shared == LoadIconW(builtin, MAKEINTRESOURCEW(-stock.iIcon)));
    HICON private = LoadImageW(builtin, MAKEINTRESOURCEW(-stock.iIcon), IMAGE_ICON, 19, 20, 0);
    CHECK(private && private != shared && DestroyIcon(private));

    UINT used = 0;
    for (int id = 0x0ffffffc; id <= 0x0fffffff; ++id) {
        int slot = SHGetIconOverlayIndexW(NULL, id);
        CHECK(1 <= slot && slot <= 15 && !(used & (1u << slot)));
        used |= 1u << slot;
    }
    CHECK(SHGetIconOverlayIndexW(stock.szPath, stock.iIcon) == -1);
    CHECK(SHGetIconOverlayIndexW(stock.szPath, -30) == SHGetIconOverlayIndexW(NULL, IDO_SHGIOI_LINK));

    // The SDK notification's first SHITEMID ends immediately after the
    // filename NUL. The second NUL terminates the whole ITEMIDLIST.
    SHChangeUpdateImageIDList packet = {0};
    packet.iIconIndex = stock.iIcon;
    packet.iCurIndex = stock.iSysImageIndex;
    packet.dwProcessID = GetCurrentProcessId();
    size_t bytes = (wcslen(stock.szPath) + 1) * sizeof(WCHAR);
    memcpy(packet.szName, stock.szPath, bytes);
    packet.cb = (USHORT)(offsetof(SHChangeUpdateImageIDList, szName) + bytes);
    CHECK(SHHandleUpdateImage((LPCITEMIDLIST)&packet) == stock.iSysImageIndex);
    packet.cb -= 2;
    CHECK(SHHandleUpdateImage((LPCITEMIDLIST)&packet) == -1);

    const IID extract_w = {0x000214fa, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    void *object = NULL;
    CHECK(SHCreateFileExtractIconW(L"Q:\\imaginary-folder", FILE_ATTRIBUTE_DIRECTORY, &extract_w, &object) ==
              S_OK &&
          object);
    const ExtractVtbl *vt = *(const ExtractVtbl **)object;
    WCHAR file[MAX_PATH];
    UINT flags = 0xff;
    int index = 0;
    CHECK(vt->location(object, GIL_OPENICON, file, MAX_PATH, &index, &flags) == S_OK);
    CHECK(flags == 0 && index == -5 && wcscmp(file, stock.szPath) == 0);
    CHECK(vt->extract(object, file, (UINT)index, NULL, &small, MAKELONG(24, 18)) == S_OK);
    CHECK(dimensions(user, gdi, small, 18) == 0);
    CHECK(DestroyIcon(small));
    CHECK(vt->release(object) == 0);

    CHECK(FreeLibrary(gdi) && FreeLibrary(user) && FreeLibrary(shell));
    puts("shell_icons ok");
    puts("PASS shell_icons");
    return 0;
}
