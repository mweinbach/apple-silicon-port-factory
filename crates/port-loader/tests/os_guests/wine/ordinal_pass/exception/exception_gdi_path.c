/* A driver-initialized rectangular CLIPOBJ and a PATHOBJ snapshot. */
#undef _WIN32_WINNT
#include "check.h"
typedef struct { ULONG unique; RECTL bounds; BYTE mode, full, style, options; } Clip;
typedef struct { ULONG flags, curves; } Path;
typedef struct { ULONG flags, count; POINTL *points; } PathData;
typedef struct { ULONG color; void *realized; ULONG flags; } Brush;
typedef struct { ULONG flags, join, cap; LONG width; float miter; ULONG count; void *style; LONG state; } Stroke;
_Static_assert(sizeof(Clip)==24 && sizeof(PathData)==16 && sizeof(Stroke)==40, "Win64 DDI");
#define NT(ret, fn, ...) ret (WINAPI *fn)(__VA_ARGS__) = (void *)GetProcAddress(u, "NtGdi" #fn); CHECK(fn)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryA("win32u.dll");
    CHECK(u);
    NT(Clip *, EngCreateClip, void);
    NT(void, EngDeleteClip, Clip *);
    NT(ULONG, CLIPOBJ_cEnumStart, Clip *, BOOL, ULONG, ULONG, ULONG);
    NT(BOOL, CLIPOBJ_bEnum, Clip *, ULONG, ULONG *);
    NT(Path *, CLIPOBJ_ppoGetPath, Clip *);
    NT(void, PATHOBJ_vGetBounds, Path *, RECTL *);
    NT(void, PATHOBJ_vEnumStart, Path *);
    NT(BOOL, PATHOBJ_bEnum, Path *, PathData *);
    NT(void, EngDeletePath, Path *);
    NT(HANDLE, EngCreateBitmap, SIZEL, LONG, ULONG, ULONG, void *);
    NT(void *, EngLockSurface, HANDLE);
    NT(void, EngUnlockSurface, void *);
    NT(BOOL, EngDeleteSurface, HANDLE);
    NT(BOOL, EngLineTo, void *, Clip *, Brush *, LONG, LONG, LONG, LONG, RECTL *, ULONG);
    NT(BOOL, EngFillPath, void *, Path *, Clip *, Brush *, POINTL *, ULONG, ULONG);
    NT(BOOL, EngStrokePath, void *, Path *, Clip *, void *, Brush *, POINTL *, Stroke *, ULONG);
    NT(BOOL, EngStrokeAndFillPath, void *, Path *, Clip *, void *, Brush *, Stroke *, Brush *, POINTL *, ULONG, ULONG);

    Clip *clip = EngCreateClip();
    CHECK(clip);
    clip->mode = clip->full = 1;
    clip->bounds = (RECTL){1,1,4,4};
    CHECK(CLIPOBJ_cEnumStart(clip, TRUE, 0, 4, 1) == 1);
    ULONG r[6] = { 99, 99, 99, 99, 99, 99 };
    CHECK(CLIPOBJ_bEnum(clip, 19, r) && r[0] == 0 && r[1] == 99);
    CHECK(!CLIPOBJ_bEnum(clip, 20, r) && r[0] == 1 && r[5] == 99);
    CHECK(!memcmp(r+1, &clip->bounds, sizeof(RECTL)));
    CHECK(!CLIPOBJ_bEnum(clip, 20, r) && r[0] == 0);
    Path *path = CLIPOBJ_ppoGetPath(clip);
    CHECK(path && path->curves == 4);
    EngDeleteClip(clip);
    PathData data = { 0 };
    RECTL box;
    PATHOBJ_vGetBounds(path, &box);
    CHECK(box.left == 16 && box.top == 16 && box.right == 65 && box.bottom == 65);
    CHECK(!PATHOBJ_bEnum(path, &data) && data.count == 4 && data.flags == 11);
    CHECK(data.points[0].x == 16 && data.points[2].y == 64);
    path->flags |= 8;
    PATHOBJ_vEnumStart(path);
    CHECK(!PATHOBJ_bEnum(path, &data) && data.count == 4);
    CHECK(data.points[0].x == 1 && data.points[2].y == 4);

    BYTE pixels[8][8] = {0};
    HANDLE h = EngCreateBitmap((SIZEL){8,8}, 8, 3, 1, pixels);
    void *s = EngLockSurface(h);
    Brush fill = { .color = 0x22 }, border = { .color = 0x31 };
    Stroke stroke = { .width = 1 };
    CHECK(s && EngFillPath(s, path, NULL, &fill, NULL, 13, 1));
    CHECK(pixels[1][1] == 0x22 && pixels[4][4] == 0);
    CHECK(EngStrokePath(s, path, NULL, NULL, &border, NULL, &stroke, 13));
    CHECK(pixels[4][4] == 0x31 && pixels[2][2] == 0x22);
    stroke.flags = 8;
    CHECK(!EngStrokeAndFillPath(s, path, NULL, NULL, &fill, &stroke, &border, NULL, 13, 2));
    CHECK(pixels[4][4] == 0x31 && pixels[2][2] == 0x22);
    stroke.flags = 0;
    CHECK(EngStrokeAndFillPath(s, path, NULL, NULL, &fill, &stroke, &border, NULL, 13, 2));
    CHECK(pixels[4][4] == 0x22 && pixels[2][2] == 0x31);
    CHECK(EngLineTo(s, NULL, &fill, 1, 6, 7, 6, NULL, 13));
    CHECK(pixels[6][1] == 0x22 && pixels[6][6] == 0x22 && pixels[6][7] == 0);
    EngDeletePath(path);
    EngUnlockSurface(s);
    CHECK(EngDeleteSurface(h));
    puts("PASS exception_gdi_path");
    return 0;
}
