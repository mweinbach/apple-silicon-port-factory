// NDR32 user marshaling of WMF handles, METAFILEPICT and TYMED_MFPICT.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <ole2.h>

#define BIND(mod, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(mod, #symbol); \
    CHECK(symbol != NULL)
#define CODEC(mod, type)                                              \
    BIND(mod, ULONG, type##_UserSize, ULONG *, ULONG, type *);        \
    BIND(mod, BYTE *, type##_UserMarshal, ULONG *, BYTE *, type *);   \
    BIND(mod, BYTE *, type##_UserUnmarshal, ULONG *, BYTE *, type *); \
    BIND(mod, void, type##_UserFree, ULONG *, type *)

static const WORD wmf[] = {
    1, 9, 0x300, 17, 0, 0, 5, 0, 0, 5, 0, META_SETWINDOWORG, 4, 6, 3, 0, 0 /* META_EOF */
};

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(ole && gdi);
    CODEC(ole, HMETAFILE);
    CODEC(ole, HMETAFILEPICT);
    CODEC(ole, STGMEDIUM);
    BIND(ole, void, ReleaseStgMedium, STGMEDIUM *);
    BIND(gdi, HMETAFILE, SetMetaFileBitsEx, UINT, const BYTE *);
    BIND(gdi, UINT, GetMetaFileBitsEx, HMETAFILE, UINT, void *);
    HMETAFILE file = SetMetaFileBitsEx(sizeof(wmf), (const BYTE *)wmf);
    CHECK(file && sizeof(METAFILEPICT) == 24);
    HMETAFILEPICT picture = GlobalAlloc(GMEM_MOVEABLE, sizeof(METAFILEPICT));
    CHECK(picture);
    METAFILEPICT *m = GlobalLock(picture);
    CHECK(m);
    m->mm = MM_ISOTROPIC;
    m->xExt = -234;
    m->yExt = 563;
    m->hMF = file;
    GlobalUnlock(picture);
    STGMEDIUM src = {0};
    src.tymed = TYMED_MFPICT;
    src.hMetaFilePict = picture;
    DWORD backing[24];
    BYTE *wire = (BYTE *)backing;
    BYTE bytes[sizeof(wmf)];
    for (ULONG flags = MSHCTX_DIFFERENTMACHINE; flags <= MSHCTX_INPROC; ++flags) {
        BOOL borrowed = flags == MSHCTX_INPROC;
        HMETAFILE h = NULL;
        memset(wire, 0xcc, sizeof(backing));
        ULONG n = borrowed ? 16 : 54;
        CHECK(HMETAFILE_UserSize(&flags, 1, &file) == n);
        CHECK(HMETAFILE_UserMarshal(&flags, wire + 1, &file) == wire + n);
        CHECK(backing[0] == 0xcccccccc && wire[n] == 0xcc);
        if (!borrowed) {
            CHECK(backing[1] == 0x52746457 && backing[2] == (DWORD)(ULONG_PTR)file);
            CHECK(backing[3] == sizeof(wmf) && backing[4] == sizeof(wmf));
            CHECK(!memcmp(wire + 20, wmf, sizeof(wmf)));
        }
        CHECK(HMETAFILE_UserUnmarshal(&flags, wire + 1, &h) == wire + n);
        CHECK((h == file) == borrowed);
        CHECK(GetMetaFileBitsEx(h, sizeof(bytes), bytes) == sizeof(bytes));
        CHECK(!memcmp(wmf, bytes, sizeof(bytes)));
        HMETAFILE_UserFree(&flags, &h);
        CHECK(GetMetaFileBitsEx(h, 0, NULL) == (borrowed ? sizeof(wmf) : 0));
        HMETAFILEPICT copy = NULL;
        n = borrowed ? 16 : 78;
        CHECK(HMETAFILEPICT_UserSize(&flags, 3, &picture) == n);
        CHECK(HMETAFILEPICT_UserMarshal(&flags, wire + 3, &picture) == wire + n);
        if (!borrowed) {
            CHECK(backing[3] == MM_ISOTROPIC && (LONG)backing[4] == -234 && backing[5] == 563);
            CHECK(!memcmp(wire + 24, "User", 4));
            CHECK(backing[7] == 0x52746457 && backing[8] == (DWORD)(ULONG_PTR)file);
            CHECK(!memcmp(wire + 44, wmf, sizeof(wmf)));
        }
        CHECK(HMETAFILEPICT_UserUnmarshal(&flags, wire + 3, &copy) == wire + n);
        CHECK(copy && (copy == picture) == borrowed);
        m = GlobalLock(copy);
        CHECK(m && m->mm == MM_ISOTROPIC && m->xExt == -234 && m->yExt == 563);
        h = m->hMF;
        GlobalUnlock(copy);
        CHECK((h == file) == borrowed && GetMetaFileBitsEx(h, 0, NULL) == sizeof(wmf));
        HMETAFILEPICT_UserFree(&flags, &copy);
        CHECK(GetMetaFileBitsEx(h, 0, NULL) == (borrowed ? sizeof(wmf) : 0));
        STGMEDIUM dst = {0};
        n = borrowed ? 24 : 86;
        CHECK(STGMEDIUM_UserSize(&flags, 0, &src) == n);
        CHECK(STGMEDIUM_UserMarshal(&flags, wire, &src) == wire + n);
        CHECK(STGMEDIUM_UserUnmarshal(&flags, wire, &dst) == wire + n);
        CHECK(dst.tymed == TYMED_MFPICT && !dst.pUnkForRelease);
        CHECK((dst.hMetaFilePict == picture) == borrowed);
        m = GlobalLock(dst.hMetaFilePict);
        CHECK(m && m->mm == MM_ISOTROPIC && m->xExt == -234 && m->yExt == 563);
        h = m->hMF;
        GlobalUnlock(dst.hMetaFilePict);
        CHECK((h == file) == borrowed);
        STGMEDIUM_UserFree(&flags, &dst);
        CHECK(dst.tymed == TYMED_NULL && GetMetaFileBitsEx(file, 0, NULL) == sizeof(wmf));
        CHECK(GetMetaFileBitsEx(h, 0, NULL) == (borrowed ? sizeof(wmf) : 0));
    }
    ReleaseStgMedium(&src);
    CHECK(src.tymed == TYMED_NULL && !GetMetaFileBitsEx(file, 0, NULL));
    CHECK(!GlobalSize(picture));
    CHECK(FreeLibrary(gdi) && FreeLibrary(ole));
    puts("PASS ole_wmf_wire");
    return 0;
}
