// Headless x64 guest. Client handle slots, DDB batches, KMT source queries.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)
#define INVALID ((LONG)0xc000000d)
#define INVALID_SOURCE ((LONG)0xc01e0304)
typedef struct {
    WCHAR device[32];
    UINT handle;
    LUID luid;
    UINT source;
} FromDisplay;

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE g = LoadLibraryW(L"gdi32.dll"), nt = LoadLibraryW(L"win32u.dll");
    HMODULE u = LoadLibraryW(L"user32.dll");
    CHECK(g && nt && u);
    BIND(nt, HGDIOBJ, NtGdiCreateClientObj, ULONG);
    BIND(nt, BOOL, NtGdiDeleteClientObj, HGDIOBJ);
    BIND(g, DWORD, GetObjectType, HGDIOBJ);
    BIND(g, UINT, GetMetaFileBitsEx, HMETAFILE, UINT, void *);
    BIND(g, HMETAFILE, SetMetaFileBitsEx, UINT, const BYTE *);
    CHECK(!NtGdiCreateClientObj(0));
    HGDIOBJ metafile = NtGdiCreateClientObj(0x260000);
    HGDIOBJ recorder = NtGdiCreateClientObj(0x660000);
    CHECK(metafile && recorder);
    CHECK(GetObjectType(metafile) == OBJ_METAFILE && GetObjectType(recorder) == OBJ_METADC);
    CHECK(((uintptr_t)metafile & 0x7f0000) == 0x260000);
    CHECK(((uintptr_t)recorder & 0x7f0000) == 0x660000);
    CHECK(!GetMetaFileBitsEx((HMETAFILE)metafile, 0, NULL));
    CHECK(NtGdiDeleteClientObj(metafile) && NtGdiDeleteClientObj(recorder));
    CHECK(!NtGdiDeleteClientObj(metafile) && !GetObjectType(recorder));
    static const WORD eof[] = {1, 9, 0x300, 12, 0, 0, 3, 0, 0, 3, 0, 0};
    HMETAFILE backed = SetMetaFileBitsEx(sizeof(eof), (const BYTE *)eof);
    CHECK(backed && GetMetaFileBitsEx(backed, 0, NULL) == sizeof(eof));
    CHECK(NtGdiDeleteClientObj(backed) && !GetMetaFileBitsEx(backed, 0, NULL));

    BIND(nt, BOOL, NtGdiFlush, void);
    BIND(g, DWORD, GdiSetBatchLimit, DWORD);
    BIND(g, HDC, CreateCompatibleDC, HDC);
    BIND(g, HBITMAP, CreateBitmap, int, int, UINT, UINT, const void *);
    BIND(g, HGDIOBJ, SelectObject, HDC, HGDIOBJ);
    BIND(g, BOOL, SetPixelV, HDC, int, int, COLORREF);
    BIND(g, COLORREF, GetPixel, HDC, int, int);
    BIND(g, BOOL, DeleteObject, HGDIOBJ);
    BIND(g, BOOL, DeleteDC, HDC);
    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP bmp = CreateBitmap(3, 1, 1, 32, NULL);
    CHECK(dc && bmp && !NtGdiDeleteClientObj(dc));
    HGDIOBJ old = SelectObject(dc, bmp);
    CHECK(old);
    DWORD previous = GdiSetBatchLimit(3);
    CHECK(SetPixelV(dc, 1, 0, 0x182736));
    CHECK(NtGdiFlush());
    CHECK(GetPixel(dc, 1, 0) == 0x182736);
    CHECK(GdiSetBatchLimit(previous) == 3);
    CHECK(SelectObject(dc, old) == bmp && DeleteObject(bmp) && DeleteDC(dc));

    BIND(g, LONG, D3DKMTCheckOcclusion, const void *);
    BIND(g, LONG, D3DKMTCheckVidPnExclusiveOwnership, const void *);
    BIND(nt, LONG, NtGdiDdDDICheckOcclusion, const void *);
    BIND(nt, LONG, NtGdiDdDDICheckVidPnExclusiveOwnership, const void *);
    BIND(g, LONG, D3DKMTOpenAdapterFromGdiDisplayName, FromDisplay *);
    BIND(g, LONG, D3DKMTCloseAdapter, const UINT *);
    BIND(u, HWND, GetDesktopWindow, void);
    HWND w = NULL;
    CHECK(D3DKMTCheckOcclusion(&w) == INVALID && NtGdiDdDDICheckOcclusion(NULL) == INVALID);
    w = GetDesktopWindow();
    CHECK(w && !D3DKMTCheckOcclusion(&w) && !NtGdiDdDDICheckOcclusion(&w));
    FromDisplay display = {L"\\\\.\\DISPLAY1", 0, {0}, 0};
    LONG status = D3DKMTOpenAdapterFromGdiDisplayName(&display);
    if (status == (LONG)0xc0000001) {
        // A headless process can have display metrics without a Metal
        // adapter. Cross-check enumeration and reject all output writes.
        BIND(nt, LONG, NtGdiDdDDIEnumAdapters2, void *);
        UINT record[5] = {0xfeed, 1, 2, 3, 4};
        struct { UINT count; void *out; } list = {1, record};
        CHECK(!NtGdiDdDDIEnumAdapters2(&list) && !list.count);
        CHECK(record[0] == 0xfeed && record[4] == 4);
        CHECK(!display.handle && !display.luid.LowPart && !display.luid.HighPart && !display.source);
        CHECK(D3DKMTCloseAdapter(&display.handle) == (LONG)0xc000000d);
        puts("win32u_clients ok, no DXGI adapter");
        puts("PASS win32u_clients");
        return 0;
    }
    CHECK(!status);
    UINT query[2] = {display.handle, display.source};
    CHECK(!D3DKMTCheckVidPnExclusiveOwnership(query));
    CHECK(!NtGdiDdDDICheckVidPnExclusiveOwnership(query));
    query[1] = UINT32_MAX;
    CHECK(NtGdiDdDDICheckVidPnExclusiveOwnership(query) == INVALID_SOURCE);
    CHECK(!D3DKMTCloseAdapter(&display.handle));
    CHECK(D3DKMTCheckVidPnExclusiveOwnership(query) == INVALID);
    puts("win32u_clients ok");
    puts("PASS win32u_clients");
    return 0;
}
