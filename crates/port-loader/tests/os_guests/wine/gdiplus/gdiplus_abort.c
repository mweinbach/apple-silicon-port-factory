// Win64 GdiplusAbort vtable and ImageAbort callback bridge, including reentry.
#undef _WIN32_WINNT
#include "check.h"

#define GP(ord, name, ...)                                                \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))

typedef struct Hook Hook;
struct Hook {
    HRESULT(WINAPI **vt)(Hook *);
    void *image;
    int(WINAPI *get_width)(void *, UINT *);
    int(WINAPI *dispose)(void *);
    int calls, stop_at, reentry_ok;
};

static HRESULT WINAPI cancel(Hook *self) {
    UINT width = 0;
    self->calls++;
    self->reentry_ok =
        !self->get_width(self->image, &width) && width == 512 && self->dispose(self->image) == 4;
    return self->calls >= self->stop_at ? E_ABORT : S_OK;
}

static BOOL WINAPI stop(void *context) {
    UINT *count = context;
    return ++*count >= 2;
}

int main(void) {
    HMODULE lib = LoadLibraryA("gdiplus.dll");
    CHECK(lib);
    GP(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    GP(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    GP(143, GdipDisposeImage, void *);
    GP(275, GdipGetImageGraphicsContext, void *, void **);
    GP(135, GdipDeleteGraphics, void *);
    GP(285, GdipGetImageWidth, void *, UINT *);
    GP(174, GdipDrawImageRectI, void *, void *, int, int, int, int);
    GP(176, GdipDrawImageRectRectI, void *, void *, int, int, int, int, int, int, int, int, UINT, void *,
       BOOL(WINAPI *)(void *), void *);
    GP(282, GdipGetImageThumbnail, void *, UINT, UINT, void **, BOOL(WINAPI *)(void *), void *);
    GP(624, GdipImageSetAbort, void *, void *);
    GP(625, GdipGraphicsSetAbort, void *, void *);
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    ULONG_PTR token = 0;
    uint64_t input[3] = {2, 0, 0};
    CHECK(shutdown_gp && !GdiplusStartup(&token, input, NULL));
    void *src = NULL, *dst = NULL, *g = NULL;
    CHECK(!GdipCreateBitmapFromScan0(512, 512, 0, 0x26200a, NULL, &src));
    CHECK(!GdipCreateBitmapFromScan0(2, 2, 0, 0x26200a, NULL, &dst));
    CHECK(!GdipGetImageGraphicsContext(dst, &g));
    CHECK(GdipImageSetAbort(NULL, NULL) == 2);
    CHECK(GdipGraphicsSetAbort(src, NULL) == 2);
    HRESULT(WINAPI * methods[])(Hook *) = {cancel};
    Hook hook = {methods, src, GdipGetImageWidth, GdipDisposeImage, 0, 2, 0};
    CHECK(!GdipImageSetAbort(src, &hook));
    CHECK(GdipDrawImageRectI(g, src, 0, 0, 2, 2) == 9);
    CHECK(hook.calls == 2 && hook.reentry_ok);
    CHECK(!GdipImageSetAbort(src, NULL));
    hook.calls = hook.reentry_ok = 0;
    CHECK(!GdipGraphicsSetAbort(g, &hook));
    CHECK(GdipDrawImageRectI(g, src, 0, 0, 2, 2) == 9);
    CHECK(hook.calls == 2 && hook.reentry_ok);
    CHECK(!GdipGraphicsSetAbort(g, NULL));
    UINT calls = 0;
    CHECK(GdipDrawImageRectRectI(g, src, 0, 0, 2, 2, 0, 0, 512, 512, 2, NULL, stop, &calls) == 9 &&
          calls == 2);
    calls = 0;
    void *thumb = (void *)1;
    CHECK(GdipGetImageThumbnail(src, 300, 300, &thumb, stop, &calls) == 9 && !thumb && calls == 2);
    CHECK(!GdipDrawImageRectI(g, src, 0, 0, 2, 2));
    CHECK(!GdipDeleteGraphics(g));
    CHECK(!GdipDisposeImage(src));
    CHECK(!GdipDisposeImage(dst));
    shutdown_gp(token);
    CHECK(FreeLibrary(lib));
    puts("gdiplus_abort OK");
    puts("PASS gdiplus_abort");
    return 0;
}
