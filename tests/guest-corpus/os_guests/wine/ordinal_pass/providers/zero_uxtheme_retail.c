// Win64 dynamic guest test for retail x64 uxtheme.dll ordinal #60
// (CreateThemeDataFromObjects, -noname, RVA 0x5ee60).
#undef _WIN32_WINNT
#include "check.h"

#define ORD(m, n) ((void *)GetProcAddress((m), MAKEINTRESOURCEA(n)))
#define SYM(m, name) ((void *)GetProcAddress((m), #name))

typedef HANDLE(WINAPI *create_from_objects_fn)(const void *, const void *, DWORD);
typedef HRESULT(WINAPI *open_file_from_data_fn)(HANDLE, HANDLE *);
typedef HRESULT(WINAPI *close_theme_fn)(HANDLE);
typedef HRESULT(WINAPI *draw_bg_fn)(HANDLE, HDC, int, int, const RECT *, const RECT *);
typedef HRESULT(WINAPI *draw_bg_ex_fn)(HANDLE, HDC, int, int, const RECT *, const void *);
typedef HRESULT(WINAPI *content_rect_fn)(HANDLE, HDC, int, int, const RECT *, RECT *);
typedef HRESULT(WINAPI *extent_rect_fn)(HANDLE, HDC, int, int, const RECT *, RECT *);
typedef HRESULT(WINAPI *part_size_fn)(HANDLE, HDC, int, int, const RECT *, int, SIZE *);
typedef BOOL(WINAPI *partial_trans_fn)(HANDLE, int, int);
typedef BOOL(WINAPI *part_defined_fn)(HANDLE, int, int);
typedef HRESULT(WINAPI *draw_text_fn)(HANDLE, HDC, int, int, LPCWSTR, int, DWORD, DWORD, const RECT *);
typedef HRESULT(WINAPI *draw_text_ex_fn)(HANDLE, HDC, int, int, LPCWSTR, int, DWORD, RECT *, const void *);

typedef HDC(WINAPI *create_compat_dc_fn)(HDC);
typedef BOOL(WINAPI *delete_dc_fn)(HDC);
typedef HBITMAP(WINAPI *create_dib_fn)(HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HGDIOBJ(WINAPI *select_obj_fn)(HDC, HGDIOBJ);
typedef BOOL(WINAPI *delete_obj_fn)(HGDIOBJ);
typedef COLORREF(WINAPI *get_pixel_fn)(HDC, int, int);

typedef struct {
    DWORD cbSize;
    DWORD dwFlags;
    RECT rcClip;
} DrawBgOpts;

static void put_u32(BYTE *base, size_t off, uint32_t value) {
    memcpy(base + off, &value, 4);
}

static void put_i32(BYTE *base, size_t off, int32_t value) {
    memcpy(base + off, &value, 4);
}

static void put_ptr(BYTE *base, size_t off, const void *ptr) {
    uintptr_t v = (uintptr_t)ptr;
    memcpy(base + off, &v, sizeof(v));
}

static HBITMAP make_dib(create_dib_fn create_dib, int w, int h, uint32_t **out_bits) {
    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    void *bits = NULL;
    HBITMAP hbm = create_dib(NULL, &bmi, DIB_RGB_COLORS, &bits, NULL, 0);
    if (hbm && out_bits) {
        *out_bits = (uint32_t *)bits;
    }
    return hbm;
}

int main(void) {
    HMODULE ux = LoadLibraryW(L"uxtheme.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(ux && gdi);

    // #60 is ordinal-only (-noname).
    CHECK(!GetProcAddress(ux, "CreateThemeDataFromObjects"));
    CHECK(!GetProcAddress(ux, "#60"));

    create_from_objects_fn create_obj = (create_from_objects_fn)ORD(ux, 60);
    open_file_from_data_fn open_file_from_data = (open_file_from_data_fn)ORD(ux, 17);
    close_theme_fn close_theme = (close_theme_fn)SYM(ux, CloseThemeData);
    draw_bg_fn draw_bg = (draw_bg_fn)SYM(ux, DrawThemeBackground);
    draw_bg_ex_fn draw_bg_ex = (draw_bg_ex_fn)SYM(ux, DrawThemeBackgroundEx);
    content_rect_fn content_rect = (content_rect_fn)SYM(ux, GetThemeBackgroundContentRect);
    extent_rect_fn extent_rect = (extent_rect_fn)SYM(ux, GetThemeBackgroundExtent);
    part_size_fn part_size = (part_size_fn)SYM(ux, GetThemePartSize);
    partial_trans_fn partial_trans = (partial_trans_fn)SYM(ux, IsThemeBackgroundPartiallyTransparent);
    part_defined_fn part_defined = (part_defined_fn)SYM(ux, IsThemePartDefined);
    draw_text_fn draw_text = (draw_text_fn)SYM(ux, DrawThemeText);
    draw_text_ex_fn draw_text_ex = (draw_text_ex_fn)SYM(ux, DrawThemeTextEx);
    CHECK(create_obj && open_file_from_data && close_theme && draw_bg && draw_bg_ex);
    CHECK(content_rect && extent_rect && part_size && partial_trans && part_defined);
    CHECK(draw_text && draw_text_ex);

    create_compat_dc_fn create_dc = (create_compat_dc_fn)SYM(gdi, CreateCompatibleDC);
    delete_dc_fn delete_dc = (delete_dc_fn)SYM(gdi, DeleteDC);
    create_dib_fn create_dib = (create_dib_fn)SYM(gdi, CreateDIBSection);
    select_obj_fn select_obj = (select_obj_fn)SYM(gdi, SelectObject);
    delete_obj_fn delete_obj = (delete_obj_fn)SYM(gdi, DeleteObject);
    get_pixel_fn get_pixel = (get_pixel_fn)SYM(gdi, GetPixel);
    CHECK(create_dc && delete_dc && create_dib && select_obj && delete_obj && get_pixel);

    // Negative parameter validation (retail 0x5ee85..0x5eef2).
    SetLastError(0x1234);
    CHECK(create_obj(NULL, NULL, 0) == NULL && GetLastError() == (DWORD)E_POINTER);

    BYTE bad_bg[0x40];
    memset(bad_bg, 0, sizeof(bad_bg));
    put_u32(bad_bg, 0x00, 2); // BT_NONE (> 1) -> NULL, LastError == 0
    SetLastError(0x1234);
    CHECK(create_obj(bad_bg, NULL, 0) == NULL && GetLastError() == 0);
    put_u32(bad_bg, 0x00, 77);
    SetLastError(0x5678);
    CHECK(create_obj(bad_bg, NULL, 0) == NULL && GetLastError() == 0);

    // Unmapped non-null pointers fail cleanly with E_POINTER.
    CHECK(create_obj((const void *)(uintptr_t)0x1000, NULL, 0) == NULL);
    CHECK(GetLastError() == (DWORD)E_POINTER);
    CHECK(create_obj(NULL, (const void *)(uintptr_t)0x1000, 0) == NULL);
    CHECK(GetLastError() == (DWORD)E_POINTER);

    // 1. CBorderFill at an unaligned (+1) offset.
    BYTE border_backing[0x41];
    memset(border_backing, 0, sizeof(border_backing));
    BYTE *bf = border_backing + 1;
    put_u32(bf, 0x00, 1);          // BT_BORDERFILL
    put_i32(bf, 0x08, 0);          // _fNoDraw = FALSE
    put_i32(bf, 0x0c, 0);          // BT_RECT
    put_u32(bf, 0x10, 0x00112233); // _crBorder
    put_i32(bf, 0x14, 2);          // _iBorderSize
    put_i32(bf, 0x20, 0);          // FT_SOLID
    put_u32(bf, 0x24, 0x00AABBCC); // _crFill
    put_i32(bf, 0x2c, 3);          // _ContentMargins: left, right, top, bottom
    put_i32(bf, 0x30, 4);
    put_i32(bf, 0x34, 5);
    put_i32(bf, 0x38, 6);

    HANDLE h_bf = create_obj(bf, NULL, 0);
    CHECK(h_bf != NULL && GetLastError() == 0);

    RECT bounds = {10, 20, 50, 70};
    RECT out = {0, 0, 0, 0};
    CHECK(content_rect(h_bf, NULL, 0, 0, &bounds, &out) == S_OK);
    CHECK(out.left == 13 && out.top == 25 && out.right == 46 && out.bottom == 64);
    RECT ext = {0, 0, 0, 0};
    CHECK(extent_rect(h_bf, NULL, -1, -1, &out, &ext) == S_OK);
    CHECK(ext.left == 10 && ext.top == 20 && ext.right == 50 && ext.bottom == 70);
    CHECK(content_rect(h_bf, NULL, 1, 0, &bounds, &out) == E_FAIL);
    CHECK(content_rect(h_bf, NULL, 0, 1, &bounds, &out) == E_FAIL);

    SetLastError(0x4321);
    CHECK(!part_defined(h_bf, 1, 0) && GetLastError() == 0);

    SIZE sz = {0, 0};
    CHECK(part_size(h_bf, NULL, 0, 0, NULL, 0, &sz) == S_OK && sz.cx == 4 && sz.cy == 4);
    CHECK(part_size(h_bf, NULL, 0, 0, NULL, 1, &sz) == S_OK && sz.cx == 5 && sz.cy == 5);
    CHECK(part_size(h_bf, NULL, 0, 0, NULL, 2, &sz) == E_INVALIDARG);

    CHECK(!partial_trans(h_bf, 0, 0) && GetLastError() == 0);
    put_i32(bf, 0x0c, 1); // BT_ROUNDRECT -> partially transparent
    CHECK(partial_trans(h_bf, 0, 0) && GetLastError() == 0);
    put_i32(bf, 0x0c, 0);

    HDC dc = create_dc(NULL);
    uint32_t *dc_bits = NULL;
    HBITMAP dc_bm = make_dib(create_dib, 16, 16, &dc_bits);
    CHECK(dc && dc_bm && dc_bits);
    HGDIOBJ old_bm = select_obj(dc, dc_bm);

    RECT dst = {0, 0, 10, 10};
    CHECK(draw_bg(h_bf, dc, 0, 0, &dst, NULL) == S_OK);
    CHECK(get_pixel(dc, 0, 0) == 0x00112233);
    CHECK(get_pixel(dc, 5, 5) == 0x00AABBCC);

    DrawBgOpts opts;
    opts.cbSize = sizeof(opts);
    opts.dwFlags = 0x04 | 0x01; // DTBG_OMITBORDER | DTBG_CLIPRECT
    opts.rcClip.left = 2;
    opts.rcClip.top = 2;
    opts.rcClip.right = 8;
    opts.rcClip.bottom = 8;
    put_u32(bf, 0x24, 0x00445566);
    CHECK(draw_bg_ex(h_bf, dc, 0, 0, &dst, &opts) == S_OK);
    CHECK(get_pixel(dc, 0, 0) == 0x00112233);
    CHECK(get_pixel(dc, 4, 4) == 0x00445566);

    // _fNoDraw = TRUE suppresses painting and marks transparent.
    put_i32(bf, 0x08, 1);
    put_u32(bf, 0x24, 0x00FF00FF);
    CHECK(partial_trans(h_bf, 0, 0));
    CHECK(draw_bg(h_bf, dc, 0, 0, &dst, NULL) == S_OK);
    CHECK(get_pixel(dc, 4, 4) == 0x00445566);
    put_i32(bf, 0x08, 0);

    opts.cbSize = 12;
    CHECK(draw_bg_ex(h_bf, dc, 0, 0, &dst, &opts) == E_INVALIDARG);
    opts.cbSize = sizeof(opts);
    opts.dwFlags = 0x10; // DTBG_COMPUTINGREGION
    CHECK(draw_bg_ex(h_bf, dc, 0, 0, &dst, &opts) == E_NOTIMPL);
    CHECK(draw_text(h_bf, dc, 0, 0, L"Hi", -1, 0, 0, &dst) == E_FAIL);

    HANDLE theme_file = NULL;
    CHECK(open_file_from_data(h_bf, &theme_file) == E_HANDLE && theme_file == NULL);
    CHECK(close_theme(h_bf) == S_OK && close_theme(h_bf) == E_HANDLE);
    CHECK(draw_bg(h_bf, dc, 0, 0, &dst, NULL) == E_HANDLE);

    // 2. CImageFile: verify exact retail alpha premultiplication & blit.
    uint32_t *main_bits = NULL;
    uint32_t *multi_bits = NULL;
    HBITMAP hbm_main = make_dib(create_dib, 4, 1, &main_bits);
    HBITMAP hbm_multi = make_dib(create_dib, 1, 1, &multi_bits);
    CHECK(hbm_main && main_bits && hbm_multi && multi_bits);
    main_bits[0] = 0x80FF8040u;
    main_bits[1] = 0x00FFAA55u;
    main_bits[2] = 0xFF123456u;
    main_bits[3] = 0x40FF0080u;
    multi_bits[0] = 0x80FFFFFFu;

    BYTE img[0x128 + 0x38];
    memset(img, 0, sizeof(img));
    put_u32(img, 0x00, 0); // BT_IMAGEFILE
    put_ptr(img, 0x08, hbm_main);
    put_i32(img, 0x14, 4);
    put_i32(img, 0x18, 1);
    put_i32(img, 0x28, 1); // _fSourceHasAlpha = TRUE
    put_i32(img, 0x78, 1); // _iMultiImageCount = 1
    put_i32(img, 0xbc, 1);
    put_i32(img, 0xc0, 2);
    put_i32(img, 0xc4, 3);
    put_i32(img, 0xc8, 4);
    put_ptr(img, 0x128, hbm_multi);
    put_i32(img, 0x128 + 0x20, 1);

    HANDLE h_img = create_obj(img, NULL, 0);
    CHECK(h_img != NULL && GetLastError() == 0);
    CHECK(main_bits[0] == 0x80804020u);
    CHECK(main_bits[1] == 0x00000000u);
    CHECK(main_bits[2] == 0xFF123456u);
    CHECK(main_bits[3] == 0x40400020u);
    CHECK(multi_bits[0] == 0x80808080u);
    CHECK(partial_trans(h_img, 0, 0) && GetLastError() == 0);
    CHECK(part_size(h_img, NULL, 0, 0, NULL, 1, &sz) == S_OK && sz.cx == 4 && sz.cy == 1);

    RECT img_bounds = {0, 0, 20, 20};
    CHECK(content_rect(h_img, NULL, 0, 0, &img_bounds, &out) == S_OK);
    CHECK(out.left == 1 && out.top == 3 && out.right == 18 && out.bottom == 16);

    RECT blit_rc = {0, 0, 4, 1};
    CHECK(draw_bg(h_img, dc, 0, 0, &blit_rc, NULL) == S_OK);
    CHECK(get_pixel(dc, 2, 0) == 0x00563412);

    put_i32(img, 0x78, 100);
    CHECK(create_obj(img, NULL, 0) == NULL && GetLastError() == (DWORD)E_INVALIDARG);
    CHECK(close_theme(h_img) == S_OK);
    CHECK(delete_obj(hbm_multi) && delete_obj(hbm_main));

    // 3. CTextDraw-only handle.
    BYTE text_obj[0x50];
    memset(text_obj, 0, sizeof(text_obj));
    put_u32(text_obj, 0x04, 0x00224466); // _crText

    HANDLE h_txt = create_obj(NULL, text_obj, 0);
    CHECK(h_txt != NULL && GetLastError() == 0);
    CHECK(draw_bg(h_txt, dc, 0, 0, &dst, NULL) == E_FAIL);
    CHECK(draw_text(h_txt, dc, 0, 0, L"Theme", -1, 0, 0, &dst) == S_OK);
    CHECK(draw_text(h_txt, dc, 1, 0, L"Theme", -1, 0, 0, &dst) == E_FAIL);

    BYTE dtt[72];
    memset(dtt, 0, sizeof(dtt));
    put_u32(dtt, 0x00, 72);
    put_u32(dtt, 0x04, 0x0001 | 0x0200); // DTT_TEXTCOLOR | DTT_CALCRECT
    put_u32(dtt, 0x08, 0x000000FF);
    RECT text_rc = {0, 0, 0, 0};
    CHECK(draw_text_ex(h_txt, dc, 0, 0, L"Theme", -1, 0, &text_rc, dtt) == S_OK);
    CHECK(text_rc.right > 0 && text_rc.bottom > 0);
    put_u32(dtt, 0x00, 8);
    CHECK(draw_text_ex(h_txt, dc, 0, 0, L"Theme", -1, 0, &text_rc, dtt) == E_INVALIDARG);
    CHECK(close_theme(h_txt) == S_OK);

    select_obj(dc, old_bm);
    CHECK(delete_obj(dc_bm) && delete_dc(dc));
    puts("PASS zero_uxtheme_retail");
    return 0;
}
