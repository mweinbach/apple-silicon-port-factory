// WM_PAINT passes all thirteen arguments to the Wine USER32 scrollbar hook.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    HWND window;
    int bar, thumb, value;
    BOOL vertical;
    unsigned hit;
} Tracking;

typedef BOOL (WINAPI *register_fn)(const ULONG_PTR *, ULONG_PTR *);
typedef void (WINAPI *unregister_fn)(void);
typedef void (WINAPI *draw_fn)(HWND,HDC,int,unsigned,const Tracking *,BOOL,BOOL,RECT *,UINT,int,int,int,BOOL);
typedef BOOL (WINAPI *info_fn)(HWND, LONG, PSCROLLBARINFO);
typedef HDC (WINAPI *new_dc_fn)(HDC);
typedef HBITMAP (WINAPI *bitmap_fn)(int,int,UINT,UINT,const void *);
typedef HGDIOBJ (WINAPI *select_fn)(HDC,HGDIOBJ);
typedef BOOL (WINAPI *delete_dc_fn)(HDC);
typedef BOOL (WINAPI *delete_fn)(HGDIOBJ);
typedef COLORREF (WINAPI *color_fn)(int);
typedef COLORREF (WINAPI *pixel_fn)(HDC,int,int);
typedef COLORREF (WINAPI *put_fn)(HDC,int,int,COLORREF);

#define GET(m,n,t) ((t)(void *)GetProcAddress(m,n))

static HDC expected_dc;
static HWND expected_window;
static BOOL expected_vertical;
static SCROLLBARINFO expected;
static RECT expected_rect;
static draw_fn draw_old;
static put_fn put;
static int calls, correct;

static void WINAPI draw(HWND h, HDC dc, int bar, unsigned hit,
                        const Tracking *tracking, BOOL arrows, BOOL interior,
                        RECT *area, UINT disabled, int line, int pos, int size, BOOL vertical) {
    if (!expected_window || h != expected_window) return;
    ++calls;
    if (dc != expected_dc || bar != SB_CTL || hit || !tracking || tracking->window ||
        !arrows || !interior || !area || memcmp(area, &expected_rect, sizeof(RECT)) ||
        disabled != 0 || line != expected.dxyLineButton ||
        pos != expected.xyThumbTop || size != expected.xyThumbBottom - pos ||
        vertical != expected_vertical) return;
    ++correct;
    draw_old(h,dc,bar,hit,tracking,arrows,interior,area,disabled,line,pos,size,vertical);
    put(dc, 3, 3, vertical ? 0x332211 : 0x664422);
    area->left = -15;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(user && gdi);
    register_fn install = GET(user,"RegisterUserApiHook",register_fn);
    unregister_fn uninstall = GET(user,"UnregisterUserApiHook",unregister_fn);
    info_fn info = GET(user,"GetScrollBarInfo",info_fn);
    new_dc_fn new_dc = GET(gdi,"CreateCompatibleDC",new_dc_fn);
    bitmap_fn bitmap = GET(gdi,"CreateBitmap",bitmap_fn);
    select_fn select_obj = GET(gdi,"SelectObject",select_fn);
    delete_fn del = GET(gdi,"DeleteObject",delete_fn);
    delete_dc_fn del_dc = GET(gdi,"DeleteDC",delete_dc_fn);
    pixel_fn pixel = GET(gdi,"GetPixel",pixel_fn);
    put = GET(gdi,"SetPixel",put_fn);
    color_fn color = GET(user,"GetSysColor",color_fn);
    CHECK(color);
    CHECK(install && uninstall && info && new_dc && bitmap && select_obj && del && del_dc && pixel && put);
    HDC dc = new_dc(NULL);
    HBITMAP image = bitmap(180,180,1,32,NULL);
    CHECK(dc && image);
    HGDIOBJ previous = select_obj(dc,image);
    CHECK(previous);
    HWND parent = CreateWindowExW(0,L"STATIC",NULL,WS_POPUP,0,0,240,240,NULL,NULL,NULL,NULL);
    CHECK(parent);
    ULONG_PTR slots[4] = {0,0,1,0};
    ULONG_PTR old[4] = {1,2,3,4};
    CHECK(!install(slots, old) && old[2] == 3);
    slots[2] = (ULONG_PTR)draw;
    CHECK(install(slots,old) && old[2]);
    draw_old = (draw_fn)(void *)old[2];
    for (int v=0; v<2; v++) {
        HWND h = CreateWindowExW(0, L"SCROLLBAR", NULL, WS_CHILD | (v ? SBS_VERT : SBS_HORZ),
                                10, 10, v ? 17 : 140, v ? 140 : 17, parent, (HMENU)(ULONG_PTR)(v+1), NULL, NULL);
        CHECK(h);
        SendMessageW(h, SBM_SETRANGE, 1, 120);
        SendMessageW(h, SBM_SETPOS, 52, 0);
        expected.cbSize = sizeof(expected);
        CHECK(info(h, OBJID_CLIENT, &expected) && expected.xyThumbTop > 0);
        CHECK(GetClientRect(h,&expected_rect));
        expected_dc = dc;
        expected_window = h;
        expected_vertical = v;
        SendMessageW(h, WM_PAINT, (WPARAM)dc, 0);
        CHECK(calls == v+1 && correct == calls);
        CHECK(pixel(dc,3,3) == (v ? 0x332211 : 0x664422));
        // Exercise the returned original directly. The interior begins at
        // slot 10 and the thumb's leading/trailing edges depend on 11/12.
        RECT area = {0, 0, v ? 20 : 120, v ? 120 : 20};
        Tracking idle = {0};
        for (int p=0; p<120; ++p) put(dc, v?10:p, v?p:10, 0x13a579);
        draw_old(h,dc,SB_CTL,0,&idle,FALSE,TRUE,&area,3,14,45,18,v);
#define PIX(pos) pixel(dc,v?10:(pos),v?(pos):10)
        CHECK(PIX(13) == 0x13a579 && PIX(14) == color(COLOR_SCROLLBAR));
        CHECK(PIX(44) == color(COLOR_SCROLLBAR) && PIX(46) == color(COLOR_BTNHIGHLIGHT));
        CHECK(PIX(54) == color(COLOR_BTNFACE));
        CHECK(PIX(62) == color(COLOR_3DDKSHADOW) && PIX(63) == color(COLOR_SCROLLBAR));
        CHECK(PIX(105) == color(COLOR_SCROLLBAR) && PIX(106) == 0x13a579);
        // Negative signed width is rejected before drawing to the HDC.
        draw_old(h,dc,SB_CTL,0,&idle,TRUE,TRUE,&area,0,12,46,-1,v);
        CHECK(PIX(13) == 0x13a579 && PIX(106) == 0x13a579);
        // Slot 9 controls independent left/right or up/down disabled state.
        draw_old(h,dc,SB_CTL,0,&idle,TRUE,FALSE,&area,1,14,45,18,v);
        CHECK(PIX(7) == 0x808080 && PIX(113) == 0);
        draw_old(h,dc,SB_CTL,0,&idle,TRUE,FALSE,&area,2,14,45,18,v);
        CHECK(PIX(7) == 0 && PIX(113) == 0x808080);
#undef PIX
        RECT after;
        CHECK(GetClientRect(h,&after) && !memcmp(&after,&expected_rect,sizeof(RECT)));
        if (v) {
            uninstall();
            SendMessageW(h, WM_PAINT, (WPARAM)dc, 0);
            CHECK(calls == 2);
        }
        expected_window = NULL;
        CHECK(DestroyWindow(h));
    }
    CHECK(DestroyWindow(parent));
    CHECK(select_obj(dc,previous) == image && del(image) && del_dc(dc));
    puts("PASS user_hook_scroll");
    return 0;
}
