// Exercise HENHMETAFILE's DWORD-aligned NDR32 representation on Win64.
#undef _WIN32_WINNT
#include "check.h"

typedef HENHMETAFILE (WINAPI *import_fn)(UINT, const BYTE *);
typedef UINT (WINAPI *bits_fn)(HENHMETAFILE, UINT, BYTE *);
typedef BOOL (WINAPI *delete_fn)(HENHMETAFILE);
typedef ULONG (WINAPI *size_fn)(ULONG *, ULONG, HENHMETAFILE *);
typedef BYTE *(WINAPI *transfer_fn)(ULONG *, BYTE *, HENHMETAFILE *);
typedef void (WINAPI *free_fn)(ULONG *, HENHMETAFILE *);
typedef HANDLE (WINAPI *duplicate_fn)(HANDLE, WORD, DWORD);
typedef struct { DWORD tymed; HANDLE handle; void *owner; } medium;
typedef void (WINAPI *release_fn)(medium *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(gdi && ole);
    import_fn create = (import_fn)(void *)GetProcAddress(gdi,"SetEnhMetaFileBits");
    bits_fn bits = (bits_fn)(void *)GetProcAddress(gdi,"GetEnhMetaFileBits");
    delete_fn drop = (delete_fn)(void *)GetProcAddress(gdi,"DeleteEnhMetaFile");
    size_fn size = (size_fn)(void *)GetProcAddress(ole,"HENHMETAFILE_UserSize");
    transfer_fn put = (transfer_fn)(void *)GetProcAddress(ole,"HENHMETAFILE_UserMarshal");
    transfer_fn get = (transfer_fn)(void *)GetProcAddress(ole,"HENHMETAFILE_UserUnmarshal");
    free_fn free_handle = (free_fn)(void *)GetProcAddress(ole,"HENHMETAFILE_UserFree");
    duplicate_fn duplicate = (duplicate_fn)(void *)GetProcAddress(ole,"OleDuplicateData");
    release_fn release = (release_fn)(void *)GetProcAddress(ole,"ReleaseStgMedium");
    CHECK(create && bits && drop && size && put && get && free_handle && duplicate && release);

    DWORD emf[32] = {1,108,[10]=0x464d4520,0x10000,128,2,1,[27]=14,20,0,16,20};
    CHECK(!create(sizeof(emf)-1, (BYTE *)emf));
    HENHMETAFILE src = create(sizeof(emf), (BYTE *)emf);
    CHECK(src && bits(src,0,NULL) == sizeof(emf));
    for (ULONG ctx = 2; ctx <= 3; ++ctx) {
        DWORD wire[38];
        memset(wire, 0xcc, sizeof(wire));
        BYTE *base = (BYTE *)wire;
        ULONG end = ctx == 3 ? 16 : 148;
        CHECK(size(&ctx,1,&src) == end);
        CHECK(put(&ctx,base+1,&src) == base+end);
        CHECK(wire[0] == 0xcccccccc && base[end] == 0xcc);
        CHECK(wire[1] == (ctx == 3 ? 0x50746457 : 0x52746457));
        if (ctx == 2) {
            CHECK(wire[3] == sizeof(emf) && wire[4] == sizeof(emf));
            CHECK(!memcmp(wire+5,emf,sizeof(emf)));
        }
        HENHMETAFILE handle = NULL;
        CHECK(get(&ctx,base+1,&handle) == base+end && handle);
        CHECK((handle == src) == (ctx == 3));
        BYTE copy[128];
        CHECK(bits(handle,sizeof(copy),copy) == sizeof(emf) && !memcmp(copy,emf,sizeof(emf)));
        HENHMETAFILE before = handle;
        free_handle(&ctx,&handle);
        CHECK(bits(before,0,NULL) == (ctx == 3 ? sizeof(emf) : 0));
        CHECK(bits(src,0,NULL) == sizeof(emf));
    }
    medium item = {64,duplicate(src,14,0),NULL};
    HANDLE saved = item.handle;
    CHECK(saved && saved != src);
    release(&item);
    CHECK(item.tymed == 0 && !bits(saved,0,NULL));
    CHECK(drop(src));
    puts("PASS com_emf");
    return 0;
}
