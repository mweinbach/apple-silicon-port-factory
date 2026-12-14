// Dynamic Win64 guest test for verified guest-local gdiplus.dll retail export:
//   GdipPlayTSClientRecord (ordinal 630)
// Cross-checks GdiplusStartup gating, protocol version query (action 0 -> 0x271b),
// session init/shutdown (actions 1/2), display depth & 8bpp palette conversion
// (actions 3/4), 8-byte-framed EMF+ TS record playback (action 5), persistent
// 64-slot object table across HDC switches, scan-ahead uncompressed & compressed
// EmfPlusSetTSClip (0x403a), EmfPlusSetTSGraphics (0x4039), unaligned & read-only
// dirtyRect handling, and caller DC bounds preservation.
#undef _WIN32_WINNT
#include "check.h"
#include <limits.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define GP_OK                    0u
#define GP_GENERIC_ERROR         1u
#define GP_INVALID_PARAMETER     2u
#define GP_OUT_OF_MEMORY         3u
#define GP_NOT_INITIALIZED       18u
#define GP_TS_CLIENT_VERSION     0x271bu

typedef struct {
    UINT32 GdiplusVersion;
    void  *DebugEventCallback;
    BOOL   SuppressBackgroundThread;
    BOOL   SuppressExternalCodecs;
} GP_STARTUP_INPUT;

typedef UINT32 (WINAPI *fn_GdiplusStartup)(ULONG_PTR *, const GP_STARTUP_INPUT *, void *);
typedef void   (WINAPI *fn_GdiplusShutdown)(ULONG_PTR);
typedef UINT32 (WINAPI *fn_GdipPlayTSClientRecord)(HDC, INT, const BYTE *, UINT, LPRECT);

typedef struct {
    uint8_t data[1024];
    size_t  len;
} RecBuf;

static void rb_push_u8(RecBuf *b, uint8_t v) {
    b->data[b->len++] = v;
}

static void rb_push_u16(RecBuf *b, uint16_t v) {
    memcpy(b->data + b->len, &v, 2);
    b->len += 2;
}

static void rb_push_i16(RecBuf *b, int16_t v) {
    memcpy(b->data + b->len, &v, 2);
    b->len += 2;
}

static void rb_push_u32(RecBuf *b, uint32_t v) {
    memcpy(b->data + b->len, &v, 4);
    b->len += 4;
}

static void rb_push_i32(RecBuf *b, int32_t v) {
    memcpy(b->data + b->len, &v, 4);
    b->len += 4;
}

static void rb_push_f32(RecBuf *b, float v) {
    memcpy(b->data + b->len, &v, 4);
    b->len += 4;
}

static void rb_push_record(RecBuf *b, uint16_t ty, uint16_t flags, const uint8_t *payload, uint32_t plen) {
    rb_push_u16(b, ty);
    rb_push_u16(b, flags);
    rb_push_u32(b, 8u + plen);
    if (plen > 0) {
        memcpy(b->data + b->len, payload, plen);
        b->len += plen;
    }
}

static void rb_solid_brush(RecBuf *b, uint8_t slot, uint32_t argb) {
    RecBuf p;
    p.len = 0;
    rb_push_u32(&p, 0xdbc01002u);
    rb_push_u32(&p, 0u);
    rb_push_u32(&p, argb);
    rb_push_record(b, 0x4008u, (uint16_t)(0x0100u | slot), p.data, (uint32_t)p.len);
}

static void rb_fill_rect_slot(RecBuf *b, uint32_t slot, int16_t x, int16_t y, int16_t w, int16_t h) {
    RecBuf p;
    p.len = 0;
    rb_push_u32(&p, slot);
    rb_push_u32(&p, 1u);
    rb_push_i16(&p, x);
    rb_push_i16(&p, y);
    rb_push_i16(&p, w);
    rb_push_i16(&p, h);
    rb_push_record(b, 0x400au, 0x4000u, p.data, (uint32_t)p.len);
}

static void rb_fill_rect_inline(RecBuf *b, uint32_t argb, int16_t x, int16_t y, int16_t w, int16_t h) {
    RecBuf p;
    p.len = 0;
    rb_push_u32(&p, argb);
    rb_push_u32(&p, 1u);
    rb_push_i16(&p, x);
    rb_push_i16(&p, y);
    rb_push_i16(&p, w);
    rb_push_i16(&p, h);
    rb_push_record(b, 0x400au, 0xc000u, p.data, (uint32_t)p.len);
}

static void rb_push_ts_delta(RecBuf *p, int16_t v) {
    if (v >= -64 && v <= 63) {
        rb_push_u8(p, (uint8_t)(0x80u | ((uint8_t)v & 0x7fu)));
    } else {
        uint16_t raw = (uint16_t)v & 0x7fffu;
        rb_push_u8(p, (uint8_t)(raw >> 8));
        rb_push_u8(p, (uint8_t)(raw & 0xffu));
    }
}

static void rb_ts_clip_raw2(RecBuf *b, const RECT *r0, const RECT *r1) {
    RecBuf p;
    p.len = 0;
    rb_push_i32(&p, r0->left);
    rb_push_i32(&p, r0->top);
    rb_push_i32(&p, r0->right);
    rb_push_i32(&p, r0->bottom);
    rb_push_i32(&p, r1->left);
    rb_push_i32(&p, r1->top);
    rb_push_i32(&p, r1->right);
    rb_push_i32(&p, r1->bottom);
    rb_push_record(b, 0x403au, 2u, p.data, (uint32_t)p.len);
}

static void rb_ts_clip_comp2(RecBuf *b, const RECT *r0, const RECT *r1) {
    RecBuf p;
    p.len = 0;
    int16_t pl = 0, pr = 0, pb = 0;
    const RECT *rs[2] = { r0, r1 };
    for (int i = 0; i < 2; i++) {
        int16_t l = (int16_t)rs[i]->left;
        int16_t t = (int16_t)rs[i]->top;
        int16_t r = (int16_t)rs[i]->right;
        int16_t bt = (int16_t)rs[i]->bottom;
        rb_push_ts_delta(&p, (int16_t)(l - pl));
        rb_push_ts_delta(&p, (int16_t)(t - pb));
        rb_push_ts_delta(&p, (int16_t)(r - pr));
        rb_push_ts_delta(&p, (int16_t)(bt - t));
        pl = l;
        pr = r;
        pb = bt;
    }
    rb_push_record(b, 0x403au, (uint16_t)(0x8000u | 2u), p.data, (uint32_t)p.len);
}

static void rb_ts_graphics(RecBuf *b, uint8_t comp_mode, float dx, float dy, int with_table) {
    RecBuf p;
    p.len = 0;
    rb_push_u32(&p, with_table ? 3u : 0u);
    rb_push_u8(&p, 4u);          /* SmoothingModeAntiAlias */
    rb_push_u8(&p, 3u);          /* TextRenderingHint */
    rb_push_u8(&p, comp_mode);   /* CompositingMode */
    rb_push_u8(&p, 2u);          /* CompositingQuality */
    rb_push_i16(&p, -3);         /* RenderingOrigin.X */
    rb_push_i16(&p, 5);          /* RenderingOrigin.Y */
    rb_push_u16(&p, 7u);         /* TextContrast */
    rb_push_u8(&p, 5u);          /* InterpolationMode */
    rb_push_u8(&p, 4u);          /* PixelOffsetMode */
    rb_push_f32(&p, 1.0f);
    rb_push_f32(&p, 0.0f);
    rb_push_f32(&p, 0.0f);
    rb_push_f32(&p, 1.0f);
    rb_push_f32(&p, dx);
    rb_push_f32(&p, dy);
    if (with_table) {
        for (int i = 0; i < 256; i++) {
            rb_push_u8(&p, (uint8_t)(255 - i));
        }
    }
    rb_push_record(b, 0x4039u, 0u, p.data, (uint32_t)p.len);
}

static int make_mem_dc(int w, int h, HDC *out_dc, HBITMAP *out_bmp) {
    BITMAPINFO bi;
    memset(&bi, 0, sizeof(bi));
    bi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;
    void *bits = NULL;
    HBITMAP bmp = CreateDIBSection(NULL, &bi, DIB_RGB_COLORS, &bits, NULL, 0);
    if (!bmp || !bits) return 0;
    HDC dc = CreateCompatibleDC(NULL);
    if (!dc) {
        DeleteObject(bmp);
        return 0;
    }
    if (!SelectObject(dc, bmp)) {
        DeleteDC(dc);
        DeleteObject(bmp);
        return 0;
    }
    *out_dc = dc;
    *out_bmp = bmp;
    return 1;
}

int main(void) {
    HMODULE gdiplus = LoadLibraryA("gdiplus.dll");
    CHECK(gdiplus != NULL);

    GET(gdiplus, fn_GdiplusStartup, GdiplusStartup);
    GET(gdiplus, fn_GdiplusShutdown, GdiplusShutdown);
    GET(gdiplus, fn_GdipPlayTSClientRecord, GdipPlayTSClientRecord);

    void *by_ord = (void *)GetProcAddress(gdiplus, MAKEINTRESOURCEA(630));
    CHECK(by_ord == (void *)pGdipPlayTSClientRecord);

    /* Before GdiplusStartup: every action returns GdiplusNotInitialized (18). */
    CHECK(pGdipPlayTSClientRecord(NULL, 0, NULL, 0, NULL) == GP_NOT_INITIALIZED);
    CHECK(pGdipPlayTSClientRecord(NULL, 1, NULL, 0, NULL) == GP_NOT_INITIALIZED);
    CHECK(pGdipPlayTSClientRecord(NULL, 5, NULL, 0, NULL) == GP_NOT_INITIALIZED);
    CHECK(pGdipPlayTSClientRecord(NULL, 99, NULL, 0, NULL) == GP_NOT_INITIALIZED);

    GP_STARTUP_INPUT si;
    memset(&si, 0, sizeof(si));
    si.GdiplusVersion = 1;
    ULONG_PTR token = 0;
    CHECK(pGdiplusStartup(&token, &si, NULL) == GP_OK && token != 0);

    /* Action 0: returns TS client protocol version 0x271b (10011). */
    CHECK(pGdipPlayTSClientRecord(NULL, 0, NULL, 0, NULL) == GP_TS_CLIENT_VERSION);

    /* Invalid action codes return InvalidParameter (2). */
    CHECK(pGdipPlayTSClientRecord(NULL, -1, NULL, 0, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(NULL, 6, NULL, 0, NULL) == GP_INVALID_PARAMETER);

    /* Action 1 with invalid/NULL HDC returns GenericError (1). */
    CHECK(pGdipPlayTSClientRecord(NULL, 1, NULL, 0, NULL) == GP_GENERIC_ERROR);
    CHECK(pGdipPlayTSClientRecord((HDC)(uintptr_t)0xdeadbeefu, 1, NULL, 0, NULL) == GP_GENERIC_ERROR);

    HDC dc1 = NULL, dc2 = NULL;
    HBITMAP bmp1 = NULL, bmp2 = NULL;
    CHECK(make_mem_dc(32, 32, &dc1, &bmp1));
    CHECK(make_mem_dc(32, 32, &dc2, &bmp2));

    /* Action 3: set color depth (unaligned 4-byte input) works before action 1. */
    uint8_t depth_buf[6] = { 0xAA, 8, 0, 0, 0, 0xBB };
    CHECK(pGdipPlayTSClientRecord(NULL, 3, NULL, 4, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(NULL, 3, depth_buf + 1, 3, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(NULL, 3, (const BYTE *)(uintptr_t)0x1000u, 4, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(NULL, 3, depth_buf + 1, 4, NULL) == GP_OK);

    /* Action 4: fails before action 1 initializes graphics. */
    uint8_t pal_buf[1026];
    memset(pal_buf, 0x55, sizeof(pal_buf));
    for (int i = 0; i < 256; i++) {
        pal_buf[1 + i * 4 + 0] = (uint8_t)i;
        pal_buf[1 + i * 4 + 1] = (uint8_t)(255 - i);
        pal_buf[1 + i * 4 + 2] = (uint8_t)(i ^ 0x5a);
        pal_buf[1 + i * 4 + 3] = 0;
    }
    CHECK(pGdipPlayTSClientRecord(dc1, 4, pal_buf + 1, 1024, NULL) == GP_INVALID_PARAMETER);

    /* Action 1: init session on dc1 (idempotent on repeat). */
    CHECK(pGdipPlayTSClientRecord(dc1, 1, NULL, 0, NULL) == GP_OK);
    CHECK(pGdipPlayTSClientRecord(NULL, 1, NULL, 0, NULL) == GP_OK);

    /* Action 4: succeeds with 8bpp depth & 1024-byte unaligned palette; rejects wrong size/depth. */
    CHECK(pGdipPlayTSClientRecord(dc1, 4, pal_buf + 1, 1020, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(dc1, 4, NULL, 1024, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(dc1, 4, pal_buf + 1, 1024, NULL) == GP_OK);

    depth_buf[1] = 16;
    CHECK(pGdipPlayTSClientRecord(dc1, 3, depth_buf + 1, 4, NULL) == GP_OK);
    CHECK(pGdipPlayTSClientRecord(dc1, 4, pal_buf + 1, 1024, NULL) == GP_INVALID_PARAMETER);
    depth_buf[1] = 32;
    CHECK(pGdipPlayTSClientRecord(dc1, 3, depth_buf + 1, 4, NULL) == GP_OK);

    /* Action 5: framing & pointer validation, including read-only dirtyRect page. */
    uint8_t bad_short[7] = { 0 };
    uint8_t bad_rec_small[8] = { 0x09, 0x40, 0, 0, 4, 0, 0, 0 };
    uint8_t bad_rec_over[8]  = { 0x09, 0x40, 0, 0, 20, 0, 0, 0 };
    CHECK(pGdipPlayTSClientRecord(dc1, 5, NULL, 12, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(dc1, 5, bad_short, 0, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(dc1, 5, bad_short, 7, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(dc1, 5, bad_rec_small, 8, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(dc1, 5, bad_rec_over, 8, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(dc1, 5, (const BYTE *)(uintptr_t)0x1000u, 8, NULL) == GP_INVALID_PARAMETER);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot) != 0);

    RecBuf probe_draw;
    probe_draw.len = 0;
    rb_fill_rect_inline(&probe_draw, 0xFFFF0000u, 0, 0, 4, 4);
    CHECK(pGdipPlayTSClientRecord(dc1, 5, probe_draw.data, (UINT)probe_draw.len,
                                  (LPRECT)(uintptr_t)0x1234u) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(dc1, 5, probe_draw.data, (UINT)probe_draw.len,
                                  (LPRECT)ro_page) == GP_INVALID_PARAMETER);
    CHECK(GetPixel(dc1, 1, 1) == 0u);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);

    /* Action 5: persistent brush slot 5 + FillRects + trailing uncompressed EmfPlusSetTSClip (0x403a),
       with unaligned dirtyRect guard bytes and caller SetBoundsRect preservation. */
    RECT caller_bounds = { 20, 21, 25, 26 };
    CHECK(SetBoundsRect(dc1, &caller_bounds, DCB_SET | DCB_ENABLE) != 0);

    RecBuf frame1;
    frame1.len = 0;
    rb_solid_brush(&frame1, 5, 0xFF102030u);
    rb_fill_rect_slot(&frame1, 5, 0, 0, 32, 32);
    RECT c0 = { 2, 3, 10, 9 };
    RECT c1 = { 14, 12, 20, 18 };
    rb_ts_clip_raw2(&frame1, &c0, &c1);

    uint8_t rect_storage[20];
    memset(rect_storage, 0xCC, sizeof(rect_storage));
    LPRECT unaligned_rc = (LPRECT)(rect_storage + 1);
    CHECK(pGdipPlayTSClientRecord(dc1, 5, frame1.data, (UINT)frame1.len, unaligned_rc) == GP_OK);
    CHECK(rect_storage[0] == 0xCC && rect_storage[17] == 0xCC &&
          rect_storage[18] == 0xCC && rect_storage[19] == 0xCC);
    RECT got1;
    memcpy(&got1, unaligned_rc, sizeof(got1));
    CHECK(got1.left == 2 && got1.top == 3 && got1.right == 20 && got1.bottom == 18);
    CHECK(GetPixel(dc1, 5, 5) == 0x00302010u);
    CHECK(GetPixel(dc1, 16, 15) == 0x00302010u);
    CHECK(GetPixel(dc1, 0, 0) == 0x00000000u);
    CHECK(GetPixel(dc1, 12, 10) == 0x00000000u);

    RECT restored_bounds = { 0, 0, 0, 0 };
    CHECK(GetBoundsRect(dc1, &restored_bounds, 0) == DCB_SET);
    CHECK(memcmp(&restored_bounds, &caller_bounds, sizeof(RECT)) == 0);

    /* Action 5: compressed EmfPlusSetTSClip (7-bit + 15-bit signed deltas) placed after FillRects. */
    RecBuf frame2;
    frame2.len = 0;
    rb_fill_rect_inline(&frame2, 0xFFAABBCCu, 0, 0, 32, 32);
    RECT k0 = { 1, 1, 4, 4 };
    RECT k1 = { 24, 24, 29, 28 };
    rb_ts_clip_comp2(&frame2, &k0, &k1);
    RECT got2 = { 0, 0, 0, 0 };
    CHECK(pGdipPlayTSClientRecord(dc1, 5, frame2.data, (UINT)frame2.len, &got2) == GP_OK);
    CHECK(got2.left == 1 && got2.top == 1 && got2.right == 29 && got2.bottom == 28);
    CHECK(GetPixel(dc1, 2, 2) == 0x00CCBBAAu);
    CHECK(GetPixel(dc1, 26, 26) == 0x00CCBBAAu);
    CHECK(GetPixel(dc1, 15, 15) == 0x00302010u);

    /* Action 5: SetTSClip-only buffer leaves dirtyRect untouched. */
    RecBuf clip_only;
    clip_only.len = 0;
    rb_ts_clip_raw2(&clip_only, &k0, &k1);
    RECT sentinel = { 11, 22, 33, 44 };
    RECT untouched = sentinel;
    CHECK(pGdipPlayTSClientRecord(dc1, 5, clip_only.data, (UINT)clip_only.len, &untouched) == GP_OK);
    CHECK(memcmp(&untouched, &sentinel, sizeof(RECT)) == 0);

    /* Action 5: non-drawing record writes {INT_MAX, INT_MAX, INT_MIN, INT_MIN} into dirtyRect. */
    RecBuf comment_rec;
    comment_rec.len = 0;
    const uint8_t msg[4] = { 't', 'e', 's', 't' };
    rb_push_record(&comment_rec, 0x4003u, 0u, msg, 4u);
    RECT empty_dirty = sentinel;
    CHECK(pGdipPlayTSClientRecord(dc1, 5, comment_rec.data, (UINT)comment_rec.len, &empty_dirty) == GP_OK);
    CHECK(empty_dirty.left == INT_MAX && empty_dirty.top == INT_MAX &&
          empty_dirty.right == INT_MIN && empty_dirty.bottom == INT_MIN);

    /* Action 5: EmfPlusSetTSGraphics (0x4039) applies transform + CompositingModeSourceCopy + 256B table. */
    RecBuf frame3;
    frame3.len = 0;
    rb_ts_graphics(&frame3, 1u, 6.0f, 4.0f, 1);
    rb_fill_rect_inline(&frame3, 0x80445566u, 0, 0, 3, 2);
    RECT got3 = { 0, 0, 0, 0 };
    CHECK(pGdipPlayTSClientRecord(dc1, 5, frame3.data, (UINT)frame3.len, &got3) == GP_OK);
    CHECK(got3.left == 6 && got3.top == 4 && got3.right == 9 && got3.bottom == 6);
    CHECK(GetPixel(dc1, 7, 5) == 0x00665544u);

    /* Action 5: switching to dc2 preserves persistent 64-slot object table (brush slot 5). */
    RecBuf frame4;
    frame4.len = 0;
    rb_fill_rect_slot(&frame4, 5, 3, 4, 5, 6);
    RECT got4 = { 0, 0, 0, 0 };
    CHECK(pGdipPlayTSClientRecord(dc2, 5, frame4.data, (UINT)frame4.len, &got4) == GP_OK);
    CHECK(got4.left == 3 && got4.top == 4 && got4.right == 8 && got4.bottom == 10);
    CHECK(GetPixel(dc2, 5, 6) == 0x00302010u);
    CHECK(GetPixel(dc2, 0, 0) == 0x00000000u);

    /* Failed HDC switch returns OutOfMemory (3) and invalidates active graphics until action 1. */
    CHECK(pGdipPlayTSClientRecord((HDC)(uintptr_t)0xdeadbeefu, 5, frame4.data,
                                  (UINT)frame4.len, NULL) == GP_OUT_OF_MEMORY);
    CHECK(pGdipPlayTSClientRecord(dc2, 5, frame4.data, (UINT)frame4.len, NULL) == GP_INVALID_PARAMETER);
    CHECK(pGdipPlayTSClientRecord(dc2, 1, NULL, 0, NULL) == GP_OK);

    /* Action 2: shutdown clears object table & session (idempotent). */
    CHECK(pGdipPlayTSClientRecord(dc2, 2, NULL, 0, NULL) == GP_OK);
    CHECK(pGdipPlayTSClientRecord(dc2, 2, NULL, 0, NULL) == GP_OK);
    CHECK(pGdipPlayTSClientRecord(dc2, 5, frame4.data, (UINT)frame4.len, NULL) == GP_INVALID_PARAMETER);

    /* Re-init after action 2 has empty object table: slot 5 draws nothing. */
    CHECK(pGdipPlayTSClientRecord(dc2, 1, NULL, 0, NULL) == GP_OK);
    RECT post_reset = sentinel;
    CHECK(pGdipPlayTSClientRecord(dc2, 5, frame4.data, (UINT)frame4.len, &post_reset) == GP_INVALID_PARAMETER);
    CHECK(!memcmp(&post_reset, &sentinel, sizeof(RECT)));
    CHECK(pGdipPlayTSClientRecord(dc2, 2, NULL, 0, NULL) == GP_OK);

    /* GdiplusShutdown restores GdiplusNotInitialized gating. */
    pGdiplusShutdown(token);
    CHECK(pGdipPlayTSClientRecord(NULL, 0, NULL, 0, NULL) == GP_NOT_INITIALIZED);

    CHECK(DeleteDC(dc2) != 0);
    CHECK(DeleteObject(bmp2) != 0);
    CHECK(DeleteDC(dc1) != 0);
    CHECK(DeleteObject(bmp1) != 0);
    CHECK(FreeLibrary(gdiplus) != 0);

    puts("PASS zero_gdiplus_retail");
    return 0;
}
