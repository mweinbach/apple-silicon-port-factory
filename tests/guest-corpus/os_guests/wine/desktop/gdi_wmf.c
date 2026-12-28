#undef _WIN32_WINNT
#include "check.h"

#define RESOLVE(name)                                           \
    use_##name = (__typeof__(&name))GetProcAddress(gdi, #name); \
    CHECK(use_##name != NULL)
#define API(name) static __typeof__(&name) use_##name
API(CreateCompatibleDC);
API(CreateCompatibleBitmap);
API(SelectObject);
API(DeleteObject);
API(DeleteDC);
API(GetCurrentObject);
API(GetObjectType);
API(GetPixel);
API(GetMetaFileBitsEx);
API(SetMetaFileBitsEx);
API(CopyMetaFileA);
API(CopyMetaFileW);
API(DeleteMetaFile);
API(EnumMetaFile);
API(PlayMetaFile);
API(PlayMetaFileRecord);
API(SetMapMode);
API(SetWindowExtEx);
API(SetViewportExtEx);
API(SaveDC);
API(RestoreDC);

static WORD file[] = {
    1,
    9,
    0x300,
    0,
    0,
    1,
    7,
    0,
    0,
    3,
    0,
    META_SAVEDC,
    7,
    0,
    META_CREATEBRUSHINDIRECT,
    BS_SOLID,
    0x1234,
    0x56,
    0,
    4,
    0,
    META_SELECTOBJECT,
    0,
    7,
    0,
    META_RECTANGLE,
    10,
    10,
    2,
    2,
    4,
    0,
    META_RESTOREDC,
    0xffff,
    4,
    0,
    META_DELETEOBJECT,
    0,
    7,
    0,
    META_SETPIXEL,
    0x8765,
    0x43,
    1,
    1,
    3,
    0,
    0,
};

static HDC target;
static BOOL(WINAPI *playing)(HDC);
static BOOL(WINAPI *recording)(HDC);
static HMETAFILE remove_during_enum;
static int step, failure;
static HGDIOBJ brush;
static HANDLETABLE *first_table;
static const uint64_t key = UINT64_C(0xEF17334A7983AA34);
#define VERIFY(expr)            \
    do {                        \
        if (!(expr)) {          \
            failure = __LINE__; \
            return 0;           \
        }                       \
    } while (0)

static int CALLBACK enumerate(HDC dc, HANDLETABLE *table, METARECORD *rec, int n, LPARAM token) {
    static const WORD ops[] = {META_SAVEDC,    META_CREATEBRUSHINDIRECT, META_SELECTOBJECT, META_RECTANGLE,
                               META_RESTOREDC, META_DELETEOBJECT,        META_SETPIXEL};
    VERIFY(dc == target && n == 1 && (uint64_t)token == key);
    VERIFY(playing(dc) && !recording(dc));
    VERIFY(step >= 0 && step < 7 && rec->rdFunction == ops[step]);
    if (!step) {
        first_table = table;
        VERIFY(!table->objectHandle[0]);
        VERIFY(use_DeleteMetaFile(remove_during_enum));
    }
    VERIFY(first_table == table);
    VERIFY(use_PlayMetaFileRecord(dc, table, rec, (UINT)n));
    if (step == 1) {
        brush = table->objectHandle[0];
        VERIFY(brush && use_GetObjectType(brush) == OBJ_BRUSH);
    } else if (step == 2) {
        VERIFY(use_GetCurrentObject(dc, OBJ_BRUSH) == brush);
    } else if (step == 5) {
        VERIFY(!table->objectHandle[0] && !use_GetObjectType(brush));
    }
    rec->rdSize = 0;
    ++step;
    return 1;
}

static int CALLBACK stop(HDC dc, HANDLETABLE *table, METARECORD *rec, int n, LPARAM token) {
    (void)dc;
    (void)table;
    (void)rec;
    (void)n;
    (void)token;
    ++step;
    return 0;
}

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi != NULL);
    RESOLVE(CreateCompatibleDC);
    RESOLVE(CreateCompatibleBitmap);
    RESOLVE(SelectObject);
    RESOLVE(DeleteObject);
    RESOLVE(DeleteDC);
    RESOLVE(GetCurrentObject);
    RESOLVE(GetObjectType);
    RESOLVE(GetPixel);
    RESOLVE(GetMetaFileBitsEx);
    RESOLVE(SetMetaFileBitsEx);
    RESOLVE(CopyMetaFileA);
    RESOLVE(CopyMetaFileW);
    RESOLVE(DeleteMetaFile);
    RESOLVE(EnumMetaFile);
    playing = (void *)GetProcAddress(gdi, "GdiIsPlayMetafileDC");
    recording = (void *)GetProcAddress(gdi, "GdiIsMetaFileDC");
    CHECK(playing && recording);
    RESOLVE(PlayMetaFile);
    RESOLVE(PlayMetaFileRecord);
    RESOLVE(SetMapMode);
    RESOLVE(SetWindowExtEx);
    RESOLVE(SetViewportExtEx);
    RESOLVE(SaveDC);
    RESOLVE(RestoreDC);

    file[3] = (WORD)(sizeof(file) / sizeof(WORD));
    BYTE raw[sizeof(file) + 2];
    raw[0] = 0x53;
    raw[sizeof(raw) - 1] = 0x8e;
    memcpy(raw + 1, file, sizeof(file));
    HMETAFILE original = use_SetMetaFileBitsEx(sizeof(file), raw + 1);
    CHECK(original && use_GetObjectType(original) == OBJ_METAFILE);
    CHECK(!use_DeleteObject(original));
    remove_during_enum = use_CopyMetaFileA(original, NULL);
    HMETAFILE copy = use_CopyMetaFileW(original, NULL);
    CHECK(copy && remove_during_enum && copy != original && remove_during_enum != original);

    target = use_CreateCompatibleDC(NULL);
    HBITMAP bitmap = use_CreateCompatibleBitmap(target, 32, 32);
    CHECK(target && bitmap);
    HGDIOBJ old = use_SelectObject(target, bitmap);
    HGDIOBJ old_brush = use_GetCurrentObject(target, OBJ_BRUSH);
    CHECK(old && old_brush);
    CHECK(!playing(target) && !recording(target));
    CHECK(use_EnumMetaFile(target, remove_during_enum, enumerate, (LPARAM)key));
    CHECK(!playing(target) && !recording(target));
    CHECK(step == 7 && !failure && !use_DeleteMetaFile(remove_during_enum));
    CHECK(use_GetCurrentObject(target, OBJ_BRUSH) == old_brush);
    CHECK(use_GetPixel(target, 5, 5) == 0x561234 && use_GetPixel(target, 1, 1) == 0x438765);
    CHECK(use_GetPixel(target, 15, 15) == 0);
    CHECK(!use_EnumMetaFile(target, copy, stop, 0) && step == 8);
    CHECK(!playing(target));

    int level = use_SaveDC(target);
    CHECK(level > 0);
    CHECK(use_SetMapMode(target, MM_ANISOTROPIC));
    CHECK(use_SetWindowExtEx(target, 16, 16, NULL));
    CHECK(use_SetViewportExtEx(target, 32, 32, NULL));
    CHECK(use_PlayMetaFile(target, original));
    CHECK(use_RestoreDC(target, level));
    CHECK(use_GetPixel(target, 15, 15) == 0x561234 && use_GetPixel(target, 2, 2) == 0x438765);

    CHECK(use_GetMetaFileBitsEx(copy, 0, NULL) == sizeof(file));
    memset(raw + 1, 0, sizeof(file));
    CHECK(use_GetMetaFileBitsEx(copy, sizeof(file), raw + 1) == sizeof(file));
    CHECK(!memcmp(raw + 1, file, sizeof(file)));
    CHECK(raw[0] == 0x53 && raw[sizeof(raw) - 1] == 0x8e);
    WORD invalid[] = {4, 0, META_SELECTOBJECT, 1};
    HANDLETABLE table = {{old_brush}};
    CHECK(!use_PlayMetaFileRecord(target, &table, (METARECORD *)invalid, 1));
    CHECK(table.objectHandle[0] == old_brush);
    WORD escape[] = {5, 0, META_ESCAPE, 9, 0};
    CHECK(!use_PlayMetaFileRecord(target, NULL, (METARECORD *)escape, 0));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(use_DeleteMetaFile(original) && use_DeleteMetaFile(copy));
    CHECK(use_SelectObject(target, old) == bitmap);
    CHECK(use_DeleteObject(bitmap) && use_DeleteDC(target));
    puts("PASS gdi_wmf");
    return 0;
}
