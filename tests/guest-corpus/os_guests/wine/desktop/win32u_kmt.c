// Win64 runtime-only guest. No device creation, driver calls or commands.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, name)                                              \
    LONG(WINAPI *name)(void *) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)
#define BAD_ARG ((LONG)0xc000000d)
#define TOO_SMALL ((LONG)0xc0000023)
typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} Info;
typedef struct {
    UINT count;
    Info *out;
} List;
typedef struct {
    LUID luid;
    UINT handle;
} FromLuid;
typedef struct {
    WCHAR name[32];
    UINT handle;
    LUID luid;
    UINT source;
} FromDisplay;
typedef struct {
    HDC dc;
    UINT handle;
    LUID luid;
    UINT source;
} FromDC;
typedef struct {
    const WCHAR *name;
    UINT handle;
    LUID luid;
} FromName;
typedef struct {
    UINT handle, type;
    void *out;
    UINT bytes;
} Query;
typedef struct {
    UINT type, bytes;
    LUID luid;
    UINT source;
    WCHAR name[128];
} DeviceName;
_Static_assert(sizeof(List) == 16 && sizeof(Info) == 20, "enum descriptors");
_Static_assert(sizeof(FromLuid) == 12 && sizeof(FromDisplay) == 80, "open descriptors");
_Static_assert(sizeof(FromDC) == 24 && sizeof(FromName) == 24, "pointer inputs");
_Static_assert(sizeof(Query) == 24 && sizeof(DeviceName) == 276, "queries");
int main(void) {
    HMODULE g = LoadLibraryW(L"gdi32.dll"), nt = LoadLibraryW(L"win32u.dll");
    CHECK(g && nt);
    BIND(g, D3DKMTEnumAdapters2);
    BIND(g, D3DKMTOpenAdapterFromGdiDisplayName);
    BIND(g, D3DKMTOpenAdapterFromDeviceName);
    BIND(g, D3DKMTCloseAdapter);
    BIND(nt, NtGdiDdDDIEnumAdapters2);
    BIND(nt, NtGdiDdDDIEnumAdapters);
    BIND(nt, NtGdiDdDDIOpenAdapterFromLuid);
    BIND(nt, NtGdiDdDDIOpenAdapterFromHdc);
    BIND(nt, NtGdiDdDDIQueryAdapterInfo);
    BIND(nt, NtGdiDdDDIGetScanLine);
    BIND(nt, NtGdiDdDDIWaitForVerticalBlankEvent);
    BIND(nt, NtGdiDdDDICloseAdapter);
    BIND(nt, NtUserDisplayConfigGetDeviceInfo);
    HDC(WINAPI * create)(LPCWSTR, LPCWSTR, LPCWSTR, const DEVMODEW *) =
        (void *)GetProcAddress(g, "CreateDCW");
    BOOL(WINAPI * drop)(HDC) = (void *)GetProcAddress(g, "DeleteDC");
    CHECK(create && drop);

    List list = {0};
    CHECK(D3DKMTEnumAdapters2(&list) == 0 && list.count == 34);
    CHECK(NtGdiDdDDIEnumAdapters2(NULL) == BAD_ARG);
    BYTE rec[22];
    memset(rec, 0xa5, sizeof(rec));
    list.out = (void *)(rec + 1);
    list.count = 1;
    CHECK(NtGdiDdDDIEnumAdapters2(&list) == 0 && list.count <= 1);
    struct {
        UINT count;
        Info items[16];
    } legacy = {0};
    CHECK(NtGdiDdDDIEnumAdapters(&legacy) == 0 && legacy.count == list.count);
    if (!list.count) {
        FromLuid absent = {{0x63a, 0}, 0x123};
        CHECK(NtGdiDdDDIOpenAdapterFromLuid(&absent) == BAD_ARG && absent.handle == 0x123);
        CHECK(rec[1] == 0xa5 && rec[20] == 0xa5);
        puts("win32u_kmt ok, no DXGI adapter");
        puts("PASS win32u_kmt");
        return 0;
    }
    CHECK(rec[0] == 0xa5 && rec[21] == 0xa5);
    Info info;
    memcpy(&info, rec + 1, sizeof(info));
    CHECK((info.handle & 0xc0000000u) && !(info.handle & 63));
    CHECK(info.sources && (info.luid.LowPart || info.luid.HighPart));
    CHECK(!memcmp(&info.luid, &legacy.items[0].luid, 8));
    CHECK(D3DKMTCloseAdapter(&legacy.items[0].handle) == 0);
    list.count = 0;
    CHECK(NtGdiDdDDIEnumAdapters2(&list) == TOO_SMALL && list.count == 0);
    CHECK(!memcmp(&info, rec + 1, sizeof(info)));
    FromLuid req = {{0, 0}, 0xaaaa};
    CHECK(NtGdiDdDDIOpenAdapterFromLuid(&req) == BAD_ARG && req.handle == 0xaaaa);
    req.luid = info.luid;
    CHECK(NtGdiDdDDIOpenAdapterFromLuid(&req) == 0 && req.handle != info.handle);
    CHECK(NtGdiDdDDICloseAdapter(&info.handle) == 0);
    CHECK(D3DKMTCloseAdapter(&info.handle) == BAD_ARG);
    BYTE out[10];
    memset(out, 0xaa, sizeof(out));
    Query q = {req.handle, 18, out + 1, 7};
    CHECK(NtGdiDdDDIQueryAdapterInfo(&q) == BAD_ARG && out[1] == 0xaa && out[8] == 0xaa);
    q.bytes = 8;
    CHECK(NtGdiDdDDIQueryAdapterInfo(&q) == 0 && out[0] == 0xaa && out[9] == 0xaa);
    ULONGLONG umd;
    memcpy(&umd, out + 1, 8);
    CHECK(umd != 0);
    q.type = 30;
    q.bytes = 4;
    CHECK(NtGdiDdDDIQueryAdapterInfo(&q) == 0 && out[1] == 1);
    q.type = 11;
    CHECK(NtGdiDdDDIQueryAdapterInfo(&q) == 0 && out[1] == 0);
    CHECK(D3DKMTCloseAdapter(&req.handle) == 0);
    CHECK(NtGdiDdDDIQueryAdapterInfo(&q) == BAD_ARG);

    DeviceName name = {4, sizeof(name), info.luid, 0, {0}};
    CHECK(NtUserDisplayConfigGetDeviceInfo(&name) == 0 && name.name[0]);
    FromName pn = {name.name, 0, {0}};
    CHECK(D3DKMTOpenAdapterFromDeviceName(&pn) == 0 && !memcmp(&pn.luid, &info.luid, 8));
    CHECK(NtGdiDdDDICloseAdapter(&pn.handle) == 0);
    FromDisplay display = {L"\\\\.\\display1", 0, {0}, 99};
    CHECK(D3DKMTOpenAdapterFromGdiDisplayName(&display) == 0 && display.source == 0);
    CHECK(!memcmp(&display.luid, &info.luid, 8));
    // D3DKMT_GETSCANLINE: 1-byte BOOLEAN, three untouched padding bytes.
    BYTE raw[18];
    memset(raw, 0xa5, sizeof(raw));
    memcpy(raw + 1, &display.handle, 4);
    memcpy(raw + 5, &display.source, 4);
    UINT wait[] = { display.handle, 0, display.source };
    CHECK(NtGdiDdDDIWaitForVerticalBlankEvent(wait) == 0);
    UINT first = 0, different = 0;
    for (int i = 0; i < 16; ++i) {
        CHECK(NtGdiDdDDIGetScanLine(raw + 1) == 0);
        UINT line;
        memcpy(&line, raw + 13, 4);
        // Headless mode is 1080p; dxgkrnl software raster has 43 + 5 blank lines.
        CHECK(line < 1128 && raw[9] == (line < 43 || line > 1123));
        CHECK(raw[0] == 0xa5 && raw[17] == 0xa5);
        CHECK(raw[10] == 0xa5 && raw[11] == 0xa5 && raw[12] == 0xa5);
        if (!i) first = line;
        if (first != line) { different = 1; break; }
        Sleep(1);
    }
    CHECK(different);
    memset(raw + 5, 0xff, 4);
    memset(raw + 9, 0xa5, 8);
    CHECK(NtGdiDdDDIGetScanLine(raw + 1) == BAD_ARG);
    memcpy(raw + 5, &display.source, 4);
    CHECK(NtGdiDdDDICloseAdapter(&display.handle) == 0);
    CHECK(NtGdiDdDDIGetScanLine(raw + 1) == BAD_ARG);
    for (int i = 9; i < 18; ++i) CHECK(raw[i] == 0xa5);
    HDC dc = create(L"DISPLAY", display.name, NULL, NULL);
    CHECK(dc);
    FromDC h = {dc, 0, {0}, 9};
    CHECK(NtGdiDdDDIOpenAdapterFromHdc(&h) == 0 && h.source == display.source);
    CHECK(!memcmp(&h.luid, &info.luid, 8));
    CHECK(D3DKMTCloseAdapter(&h.handle) == 0 && drop(dc));
    CHECK(NtGdiDdDDIOpenAdapterFromHdc(&h) == BAD_ARG);
    puts("win32u_kmt ok, queried DXGI guest adapter");
    puts("PASS win32u_kmt");
    return 0;
}
