// Wine 12.0-rc2 d3d11.spec forwards adapter access to GDI32. No device,
// presentation, display changes or submission of GPU work is required.
#undef _WIN32_WINNT
#include "check.h"
#define BAD_ARG ((LONG)0xc000000d)
typedef LONG(WINAPI *Invoke)(void *);
typedef struct {
    WCHAR name[32];
    UINT handle;
    LUID luid;
    UINT source;
} Open;
typedef struct {
    UINT handle, type;
    void *out;
    UINT size;
} Query;
_Static_assert(sizeof(Open) == 80 && sizeof(Query) == 24, "Win64 layout");
int main(void) {
    HMODULE g = LoadLibraryW(L"gdi32.dll"), d = LoadLibraryW(L"d3d11.dll");
    CHECK(g && d && d != g && is_port_builtin(d));
    Invoke open = (void *)GetProcAddress(d, "D3DKMTOpenAdapterFromGdiDisplayName");
    Invoke close = (void *)GetProcAddress(d, "D3DKMTCloseAdapter");
    Invoke other_close = (void *)GetProcAddress(g, "D3DKMTCloseAdapter");
    Invoke query = (void *)GetProcAddress(d, "D3DKMTQueryAdapterInfo");
    Invoke other_query = (void *)GetProcAddress(g, "D3DKMTQueryAdapterInfo");
    Invoke owner = (void *)GetProcAddress(d, "D3DKMTCheckVidPnExclusiveOwnership");
    CHECK(open && close && query && owner && other_close && other_query);
    CHECK(GetProcAddress(g, "D3DKMTEnumAdapters2") && !GetProcAddress(d, "D3DKMTEnumAdapters2"));
    CHECK(close(NULL) == BAD_ARG && owner(NULL) == BAD_ARG && query(NULL) == BAD_ARG);
    Open rec = {L"bad-name", 0xdeadbeef, {0}, UINT_MAX};
    CHECK(open(&rec) < 0 && rec.handle == 0xdeadbeef && rec.source == UINT_MAX);
    wcscpy(rec.name, L"\\\\.\\DISPLAY1");
    BYTE buf[82], out[6];
    memset(buf, 0xac, sizeof(buf));
    memset(out, 0xe7, sizeof(out));
    memcpy(buf + 1, &rec, sizeof(rec));
    LONG result = open(buf + 1);
    memcpy(&rec, buf + 1, sizeof(rec));
    CHECK(buf[0] == 0xac && buf[81] == 0xac);
    if (result == 0) {
        CHECK(rec.handle && rec.handle != 0xdeadbeef && rec.source == 0);
        UINT key[2] = {rec.handle, UINT_MAX};
        CHECK(owner(key) == (LONG)0xc01e0304);
        Query q = {rec.handle, 30, out + 1, 3};
        CHECK(query(&q) == BAD_ARG && out[1] == 0xe7);
        q.size = 4;
        CHECK(other_query(&q) == 0);
        UINT count = 0;
        memcpy(&count, out + 1, sizeof(count));
        CHECK(count == 1);
        memset(out + 1, 0, 4);
        CHECK(query(&q) == 0 && out[0] == 0xe7 && out[5] == 0xe7);
        memcpy(&count, out + 1, sizeof(count));
        CHECK(count == 1);
        CHECK(other_close(&rec.handle) == 0);
        CHECK(close(&rec.handle) == BAD_ARG && query(&q) == BAD_ARG);
        CHECK(open(&rec) == 0 && close(&rec.handle) == 0);
    } else {
        // A headless runtime may have no available adapter. Cross-check the
        // provider before accepting the absence path.
        Invoke enum_adapters = (void *)GetProcAddress(g, "D3DKMTEnumAdapters2");
        BYTE adapter[20];
        struct {
            UINT count;
            void *items;
        } one = {1, adapter};
        CHECK(enum_adapters(&one) == 0 && one.count == 0);
        CHECK(rec.handle == 0xdeadbeef && rec.source == UINT_MAX);
    }
    CHECK(FreeLibrary(d) && FreeLibrary(g));
    puts("PASS d3d11_kmt");
    return 0;
}
